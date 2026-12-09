<#
.SYNOPSIS
    Release-batch composition: run one baseline build and one candidate build over
    the repository's own benchmark route and publish the standard scorecard.

.DESCRIPTION
    A port batch is a set of changes that only means something measured together:
    upstream's +12% median / -41% longest-spike batch was one composition, not a
    pile of per-PR numbers. This script is the repository's tool for landing such
    a composition (the P1 batch: keep-world-pipelines, drawn residency, shared
    heaps, descriptor sweep, detiled coalescing, prewarm ranking, preload,
    copy-prefetch, warm manifest, FP16 probe/wave policy, TAA scaffold, and the
    next port batches after it) with the same metric vocabulary upstream used.

    It does not re-implement the benchmark. It wraps `scripts\bench.ps1`
    (the repo's own route runner, `-Report` included) and reads the two formats
    that already exist, adding no new game data:

      * the per-run scorecard `scripts\bench.ps1 -Report` writes next to the
        play log (`.scorecard.json`: generated / log / gpu / driver / spots[],
        each spot having spot, seconds, frames, avg_fps, fps{}, frame_ms{},
        prep_ms{}, draws{});
      * the play log the run wrote, whose `BENCH_SPOT_END ... elapsed_s=
        frames= avg_fps= p1_low= p95_ms= p99_ms= max_ms= gt50= gt100=` line is
        the route's own frame-time summary, plus `BENCH_COMPLETE` for a route
        that finished. The p99 and longest-spike metrics exist only there
        (bench.ps1's scorecard keeps p95 and max of the sampled frames), so the
        log fills them in; nothing else is derived.

    Modes:
      * default: warm-up runs, then -Runs measured runs per arm in alternating
        order (baseline/candidate, candidate/baseline, ...), pipeline-building
        runs left out (the same rule `scripts\ab.ps1` uses), then the published
        scorecard is written and the table printed;
      * -DryRun: print every command the run would execute, write nothing,
        launch nothing (no title, no victory.exe, no GPU needed);
      * -SelfTest: validate the parsing and aggregation geometry against
        synthetic scorecards and logs (no game, no exe); exits nonzero on a
        failed check;
      * -ParseOnly: re-aggregate and re-publish an earlier runs\batch-<tag> from
        its own `scorecard.json` (the published `runs[]` rows are the input), so
        a table can be recomputed without the title;
      * -Quick: the go/no-go gate from AGENTS.md ("Performance / A/B testing
        gate"): exactly one measured run per arm, no warm-up runs, and the
        checked-in full street route scripts\bench\street_route.toml unless -Config is
        given. One run A against one run B only decides "worth measuring
        properly" or "not a win"; it is a filter, not a published number.

    Inputs:
      * two `victory.exe` builds: -Baseline <path> and -Candidate <path>
        (omit either and the build in target\<Build>\ is used). Build each ref
        with the repo's build command first, for example
        `cargo build --locked --profile diag -p victory --features diagnostics`
        and copy/point at its `target\diag\victory.exe`; -BaselineRef and
        -CandidateRef record which git ref each binary came from in the
        published artifact (provenance only - this script does not check
        anything out or build);
      * or one build with two switch sets: -BaselineMore / -CandidateMore are
        `VICTORY_*` hashtables (e.g. the batch's switches on versus off), like
        `scripts\ab.ps1 -A/-B`, and are forwarded through bench.ps1 -More;
      * -Exe is the title executable, as in bench.ps1; -Config picks the route
        (default: the saved bookmarks or builtin:cruise);
      * -RequireCandidateLine <regex> makes a gate honest: a candidate run whose
        log does not contain the pattern (the switch's own "on" line or counter)
        is unusable, because the treatment was not applied. -DryRun prints it.

    Metric vocabulary (also written into `scorecard.metric_vocabulary` and
    documented in README.md, "Release batch composition"). Each is computed over
    the arm's usable runs; a spot is identified by the route step's name, and
    the composition row pools every spot of every usable run (each spot-run is
    one sample, the same weight as in the run order):

      median_fps      median of the per-run average fps
      avg_fps         mean of the per-run average fps
      p95_ms          median of the per-run 95th-percentile frame times (ms)
      p99_ms          median of the per-run 99th-percentile frame times (ms)
      longest_spike_ms  the longest single frame time of any usable run (max of
                        per-run max_ms)
      delta           (candidate - baseline) / baseline * 100, sign kept:
                      positive fps is more fps, negative ms is shorter frames;
                      |delta| under -NoisePct is "within noise".

    Published artifact (`runs\batch-<tag>\`, git-ignored):
      * scorecard.json  - the machine-readable scorecard, schema
                          `revictory.batch.scorecard/1` (fields below);
      * scorecard.md    - the same numbers as markdown tables;
      * <run>.txt / <run>-parse.txt / <run>.scorecard.json - per-run console
        and the bench.ps1 scorecard each run produced, for auditing;
      * logs\play-batch-<run>.log - the play log each run wrote (kept so the
        scorecard's log field resolves).

    scorecard.json shape (revictory.batch.scorecard/1):
      schema, generated, tag,
      metric_vocabulary: { median_fps, avg_fps, p95_ms, p99_ms,
                           longest_spike_ms, delta },
      source:            { runner, run_scorecards, spot_summaries },
      settings:          { exe, build, config, gpu, runs, warm_runs,
                           max_fresh_pipelines, noise_pct, out_dir, log_dir },
      arms:              { baseline|candidate:
                           { name, label, victory, ref, switches{} } },
      machine:           { gpu, driver } | null,
      composition:       { baseline|<metric summary>, candidate|<...>,
                           delta: { <metric>: { pct, verdict } } },
      spots:             [ { spot, baseline|null, candidate|null,
                             delta|null } ],
      runs:              [ { arm, run, usable, complete, why, log,
                             health{fresh,pipe_making,compile_waits,
                                    slow_pipelines,screen_waits},
                             spots[ { spot, seconds, frames, avg_fps,
                                      p1_low, p95_ms, p99_ms,
                                      longest_spike_ms, gt50, gt100 } ] } ],
      warnings:          [ string ],
      where a <metric summary> is
        { median_fps, avg_fps, p95_ms, p99_ms, longest_spike_ms,
          fps_samples, p95_samples, p99_samples, spike_samples }.

    Everything here must parse under Windows PowerShell 5.1 and PowerShell 7,
    like the rest of scripts\*.ps1 (cargo test -p xtask scripts checks it), so
    no PS7-only syntax is used.

.EXAMPLE
    # Land the whole P1 port batch as one measured composition:
    cargo build --locked --profile diag -p victory --features diagnostics
    scripts\batch.ps1 -Exe D:\Games\GTAVI\Game\game_scarlett_master.exe `
        -Baseline D:\builds\main\victory.exe -Candidate D:\builds\p1\victory.exe `
        -BaselineRef dd307da3 -CandidateRef p1-batch -Runs 4 -Tag p1-batch

.EXAMPLE
    # One build, two switch sets (the batch switches off versus on):
    scripts\batch.ps1 -Exe D:\Games\GTAVI\Game\game_scarlett_master.exe `
        -BaselineMore @{ VICTORY_KEEP_WORLD_PIPELINES = '0' } `
        -CandidateMore @{ VICTORY_KEEP_WORLD_PIPELINES = '1' } -Runs 4 -Tag p1-switches

.EXAMPLE
    # What a real run would do, without launching anything:
    scripts\batch.ps1 -Exe C:\game\title.exe -Baseline C:\b\a.exe -Candidate C:\b\b.exe -DryRun

.EXAMPLE
    # Validate the parser/aggregation geometry (no game, no exe):
    scripts\batch.ps1 -SelfTest

.EXAMPLE
    # Recompute the table from an earlier run's published scorecard:
    scripts\batch.ps1 -ParseOnly -Tag p1-batch
#>
param(
    # The title's executable, as in scripts\bench.ps1.
    [string]$Exe,
    # The two victory.exe builds: baseline (e.g. main) and candidate (the batch).
    # Omitted: target\<Build>\victory.exe is used for that arm.
    [string]$Baseline,
    [string]$Candidate,
    # Labels recorded in the published scorecard (default: the exe file name).
    [string]$BaselineLabel,
    [string]$CandidateLabel,
    # Git refs the two binaries were built from: provenance recorded in the
    # artifact only (default: this checkout's short HEAD).
    [string]$BaselineRef,
    [string]$CandidateRef,
    # Per-arm VICTORY_* switch sets, forwarded through bench.ps1 -More.
    [hashtable]$BaselineMore = @{},
    [hashtable]$CandidateMore = @{},
    # Route selection and machine settings, forwarded to bench.ps1.
    [string]$Config,
    [string]$Gpu,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    # Measured runs per arm (pairs balance the run order; 4 = two pairs).
    [ValidateRange(1, 100)][int]$Runs = 4,
    # Unmeasured warm-up runs per arm before the measured ones (pipelines).
    [ValidateRange(0, 20)][int]$WarmRuns = 1,
    # Runs that still compiled more than this many host pipelines are left out
    # (same rule as scripts\ab.ps1; -1 from the log means "not said").
    [int]$MaxFreshPipelines = 5,
    # |delta| under this percent is reported as within noise.
    [double]$NoisePct = 0.5,
    # A regex the candidate arm's play log must contain, e.g. the switch's own
    # "on" line (`hot-page locking on`, `merged_draws=`, `frame pipeline (`).
    # A candidate run without it is unusable: the treatment was not applied, so
    # the comparison would be A against A (AGENTS.md, gate rule 1).
    [string]$RequireCandidateLine = '',
    # Artifact directory: runs\batch-<Tag>. Empty: a timestamp tag.
    [ValidatePattern('^[A-Za-z0-9._-]*$')][string]$Tag = '',
    [string]$CacheDir,
    [string]$DataDir,
    [string]$LogDir,
    # The go/no-go gate: one run per arm, no warm-ups, the full street route.
    [switch]$Quick,
    [switch]$SelfTest,
    [switch]$DryRun,
    [switch]$ParseOnly
)
$ErrorActionPreference = 'Stop'

# The go/no-go gate (AGENTS.md): one run per arm, no warm-up, and the checked-in
# full street route unless -Config picks another. Resolved after the params so the
# settings written into the scorecard show exactly what ran.
if ($Quick) {
    $Runs = 1
    $WarmRuns = 0
    if (-not $Config) { $Config = Join-Path $PSScriptRoot 'bench\street_route.toml' }
    Write-Host "Quick gate: one measured run per arm, no warm-up (route $Config). See AGENTS.md." -ForegroundColor Yellow
}

# ------------------------------------------------------------ shared helpers --
# Pure functions over strings, logs, scorecards and numbers: the run does the
# I/O, -SelfTest checks these against synthetic inputs without launching
# anything. They keep the script standalone (no dot-sourcing, so every
# scripts\*.ps1 still parses and runs on its own).

# A number as the logs and JSON write it ('.' decimal), or $null. The casts are
# invariant: a Russian/European locale must not read "60.5" as 605 or fail.
function ConvertTo-InvariantDouble {
    param([object]$Raw)
    if ($null -eq $Raw) { return $null }
    $text = ([string]$Raw).Trim()
    if ($text.Length -eq 0) { return $null }
    $value = 0.0
    $style = [System.Globalization.NumberStyles]::Float
    $culture = [System.Globalization.CultureInfo]::InvariantCulture
    if ([double]::TryParse($text, $style, $culture, [ref]$value)) { return $value }
    return $null
}

# An integer field, or $null.
function ConvertTo-InvariantInt {
    param([object]$Raw)
    $value = ConvertTo-InvariantDouble $Raw
    if ($null -eq $value) { return $null }
    return [int][Math]::Round($value)
}

# Why a run does not count as the treatment, or '' when the required line is
# present (or none was required). Pure, so -SelfTest checks it without a run.
function Test-TreatmentApplied {
    param([string]$Text, [string]$Pattern)
    if (-not $Pattern) { return '' }
    if ($Text -match $Pattern) { return '' }
    return "log lacks the -RequireCandidateLine pattern '$Pattern' (the treatment may not be applied)"
}

# A value quoted for a -DryRun command line.
function Quote-Arg {
    param([string]$Text)
    if ($null -eq $Text) { return "''" }
    return "'" + $Text.Replace("'", "''") + "'"
}

# A switch set as the published `switches{}` object: sorted, string values, so
# scorecard.json is stable between runs and diffs.
function ConvertTo-SwitchObject {
    param([hashtable]$Switches)
    $out = [ordered]@{}
    if ($null -ne $Switches) {
        foreach ($key in ($Switches.Keys | Sort-Object)) {
            $out[[string]$key] = [string]$Switches[$key]
        }
    }
    return [PSCustomObject]$out
}

# tracing's `name=value` field from one log line (message-first or fields-first
# both work: this searches the whole line). A quoted value (a spot name with a
# space) is returned without the quotes.
function Get-FieldValue {
    param([string]$Line, [string]$Name)
    if (-not $Line) { return $null }
    $pattern = '(?:^|\s)' + [regex]::Escape($Name) + '=(?:"([^"]*)"|(\S+))'
    $match = [regex]::Match($Line, $pattern)
    if (-not $match.Success) { return $null }
    if ($match.Groups[1].Success) { return $match.Groups[1].Value }
    return $match.Groups[2].Value.Trim('"')
}

# One measured spot of one run, in the vocabulary both sources are read into.
# MaxMs is the route's own BENCH_SPOT_END max_ms, the longest spike; it is not
# the bench scorecard's frame_ms.max, which is only a fallback when the log
# summary is missing.
function New-SpotMeasurement {
    param([string]$Name)
    [PSCustomObject]@{
        Spot    = $Name
        Seconds = $null
        Frames  = $null
        AvgFps  = $null
        P1Low   = $null
        P95Ms   = $null
        P99Ms   = $null
        MaxMs   = $null
        Gt50    = $null
        Gt100   = $null
    }
}

function Copy-SpotMeasurement {
    param([object]$Spot)
    $copy = New-SpotMeasurement ([string]$Spot.Spot)
    $copy.Seconds = $Spot.Seconds
    $copy.Frames = $Spot.Frames
    $copy.AvgFps = $Spot.AvgFps
    $copy.P1Low = $Spot.P1Low
    $copy.P95Ms = $Spot.P95Ms
    $copy.P99Ms = $Spot.P99Ms
    $copy.MaxMs = $Spot.MaxMs
    $copy.Gt50 = $Spot.Gt50
    $copy.Gt100 = $Spot.Gt100
    return $copy
}

# The play log a bench route writes: BENCH_SPOT_START / BENCH_SPOT_END blocks
# (the END line carries elapsed_s, frames, avg_fps, p1_low, p95_ms, p99_ms,
# max_ms, gt50, gt100) and BENCH_COMPLETE. Missing values stay $null.
function Read-BenchLog {
    param([string]$Text)
    $spots = [System.Collections.Generic.List[object]]::new()
    $complete = $false
    $current = $null
    if ($Text) {
        if ($Text -match 'BENCH_COMPLETE') { $complete = $true }
        foreach ($line in ($Text -split "`r?`n")) {
            if ($line -match 'BENCH_SPOT_START') {
                $name = Get-FieldValue $line 'spot'
                if (-not $name) { $name = 'spot_' + ($spots.Count + 1) }
                $current = New-SpotMeasurement $name
                continue
            }
            if ($line -match 'BENCH_SPOT_END') {
                if ($null -eq $current) {
                    $name = Get-FieldValue $line 'spot'
                    if (-not $name) { $name = 'spot_' + ($spots.Count + 1) }
                    $current = New-SpotMeasurement $name
                }
                $endName = Get-FieldValue $line 'spot'
                if ($endName) { $current.Spot = $endName }
                $current.Seconds = ConvertTo-InvariantDouble (Get-FieldValue $line 'elapsed_s')
                $current.Frames = ConvertTo-InvariantInt (Get-FieldValue $line 'frames')
                $current.AvgFps = ConvertTo-InvariantDouble (Get-FieldValue $line 'avg_fps')
                $current.P1Low = ConvertTo-InvariantDouble (Get-FieldValue $line 'p1_low')
                $current.P95Ms = ConvertTo-InvariantDouble (Get-FieldValue $line 'p95_ms')
                $current.P99Ms = ConvertTo-InvariantDouble (Get-FieldValue $line 'p99_ms')
                $current.MaxMs = ConvertTo-InvariantDouble (Get-FieldValue $line 'max_ms')
                $current.Gt50 = ConvertTo-InvariantInt (Get-FieldValue $line 'gt50')
                $current.Gt100 = ConvertTo-InvariantInt (Get-FieldValue $line 'gt100')
                $spots.Add($current)
                $current = $null
            }
        }
    }
    [PSCustomObject]@{
        Complete = $complete
        Spots    = @($spots.ToArray())
    }
}

# The per-run scorecard scripts\bench.ps1 -Report wrote (JSON already parsed by
# ConvertFrom-Json). It has no p99 and only the sampled-frame max, so this is
# the fallback source: the log's BENCH_SPOT_END fills the tail metrics.
function Read-BenchScorecard {
    param([object]$Json)
    $spots = [System.Collections.Generic.List[object]]::new()
    if ($null -ne $Json) {
        foreach ($raw in @($Json.spots)) {
            if ($null -eq $raw) { continue }
            $spot = New-SpotMeasurement ([string]$raw.spot)
            $spot.Seconds = ConvertTo-InvariantDouble $raw.seconds
            $spot.Frames = ConvertTo-InvariantInt $raw.frames
            if ($null -ne $raw.avg_fps) {
                $spot.AvgFps = ConvertTo-InvariantDouble $raw.avg_fps
            } elseif ($null -ne $raw.fps) {
                $spot.AvgFps = ConvertTo-InvariantDouble $raw.fps.avg
            }
            if ($null -ne $raw.frame_ms) {
                $spot.P95Ms = ConvertTo-InvariantDouble $raw.frame_ms.p95
                $spot.MaxMs = ConvertTo-InvariantDouble $raw.frame_ms.max
            }
            $spots.Add($spot)
        }
    }
    return @($spots.ToArray())
}

# One spot's measurement from both sources: the log's BENCH_SPOT_END wins where
# it has a value (it is the route's own summary, and the only source of p99 and
# the exact longest spike), the bench scorecard fills what it has, and an order
# is kept (scorecard order first, then log-only spots) so tables follow the
# route rather than sorting it.
function Merge-SpotMeasurements {
    param([object[]]$LogSpots, [object[]]$ScorecardSpots)
    $order = [System.Collections.Generic.List[string]]::new()
    $byName = @{}
    foreach ($spot in @($ScorecardSpots)) {
        if ($null -eq $spot) { continue }
        $key = [string]$spot.Spot
        if (-not $byName.ContainsKey($key)) { $order.Add($key) }
        $byName[$key] = Copy-SpotMeasurement $spot
    }
    foreach ($spot in @($LogSpots)) {
        if ($null -eq $spot) { continue }
        $key = [string]$spot.Spot
        if (-not $byName.ContainsKey($key)) {
            $order.Add($key)
            $byName[$key] = Copy-SpotMeasurement $spot
            continue
        }
        $merged = $byName[$key]
        if ($null -ne $spot.Seconds) { $merged.Seconds = $spot.Seconds }
        if ($null -ne $spot.Frames) { $merged.Frames = $spot.Frames }
        if ($null -ne $spot.AvgFps) { $merged.AvgFps = $spot.AvgFps }
        if ($null -ne $spot.P1Low) { $merged.P1Low = $spot.P1Low }
        if ($null -ne $spot.P95Ms) { $merged.P95Ms = $spot.P95Ms }
        if ($null -ne $spot.P99Ms) { $merged.P99Ms = $spot.P99Ms }
        if ($null -ne $spot.MaxMs) { $merged.MaxMs = $spot.MaxMs }
        if ($null -ne $spot.Gt50) { $merged.Gt50 = $spot.Gt50 }
        if ($null -ne $spot.Gt100) { $merged.Gt100 = $spot.Gt100 }
    }
    $out = [System.Collections.Generic.List[object]]::new()
    foreach ($key in $order) { $out.Add($byName[$key]) }
    return @($out.ToArray())
}

# What a run's log says about pipeline building. A run that still compiled host
# pipelines is not a measurement of the composition: its frames carry compile
# waits. The rule is scripts\ab.ps1's (kept here so this script stands alone):
# transient hitch signs are scoped to the BENCH_SPOT_START..END windows so
# boot/loading compiles do not disqualify an otherwise warm run.
function Get-RunHealth {
    param([string]$Text)
    $scoped = $Text
    if ($Text -match 'BENCH_SPOT_START') {
        $inSpot = $false
        $kept = [System.Collections.Generic.List[string]]::new()
        foreach ($line in ($Text -split "`r?`n")) {
            if ($line -match 'BENCH_SPOT_START') { $inSpot = $true }
            if ($inSpot) { $kept.Add($line) }
            if ($line -match 'BENCH_SPOT_END') { $inSpot = $false }
        }
        $scoped = $kept -join "`n"
    }
    $pipeMaking = 0
    foreach ($match in [regex]::Matches($scoped, 'pipe_making=(\d+)')) {
        $pipeMaking += [int]$match.Groups[1].Value
    }
    $fresh = [regex]::Matches($Text, '(\d+) compiled fresh')
    [PSCustomObject]@{
        # -1: the log does not say (an older build; the other signs decide).
        Fresh         = if ($fresh.Count -gt 0) { [int]$fresh[$fresh.Count - 1].Groups[1].Value } else { -1 }
        PipeMaking    = $pipeMaking
        CompileWaits  = ([regex]::Matches($scoped, 'pipeline compile wait stalled frame')).Count
        SlowPipelines = ([regex]::Matches($scoped, 'host pipeline took long to make')).Count
        ScreenWaits   = ([regex]::Matches($scoped, 'a pass over the screen was waited for')).Count
    }
}

# Whether a run's log is free of pipeline building, and why not when it is not.
function Test-RunMeasurable {
    param([object]$Health, [int]$FreshLimit)
    $freshOk = ($Health.Fresh -lt 0) -or ($Health.Fresh -le $FreshLimit)
    $why = @()
    if (-not $freshOk) { $why += "$($Health.Fresh) host pipelines compiled fresh (limit $FreshLimit)" }
    if ($Health.PipeMaking -gt 0) { $why += "pipe_making=$($Health.PipeMaking) in the log" }
    if ($Health.CompileWaits -gt 0) { $why += "$($Health.CompileWaits) pipeline compile wait(s)" }
    if ($Health.SlowPipelines -gt 0) { $why += "$($Health.SlowPipelines) slow host pipelines made" }
    if ($Health.ScreenWaits -gt 0) { $why += "$($Health.ScreenWaits) pass(es) over the screen waited for a pipeline" }
    [PSCustomObject]@{
        Ok     = ($why.Count -eq 0)
        Reason = ($why -join ', ')
    }
}

# The positive finite numbers of a list (0 / missing / NaN never enter a mean or
# a median: an empty BENCH_SPOT_END summary writes 0.0).
function Get-PositiveNumbers {
    param([object]$Values)
    $out = [System.Collections.Generic.List[double]]::new()
    foreach ($value in @($Values)) {
        if ($null -eq $value) { continue }
        $number = ConvertTo-InvariantDouble $value
        if ($null -eq $number) { continue }
        if ([double]::IsNaN($number) -or [double]::IsInfinity($number)) { continue }
        if ($number -gt 0.0) { $out.Add($number) }
    }
    return $out.ToArray()
}

# Median of the already-filtered values: the middle one, or the mean of the two
# middle ones for an even count (the usual definition; [1,2,3,4] = 2.5).
function Get-Median {
    param([object]$Values)
    $numbers = @($Values)
    if ($numbers.Count -eq 0) { return $null }
    $sorted = @($numbers | Sort-Object)
    $middle = [int][Math]::Floor($sorted.Count / 2)
    if (($sorted.Count % 2) -eq 1) { return [double]$sorted[$middle] }
    return ([double]$sorted[$middle - 1] + [double]$sorted[$middle]) / 2.0
}

function Get-Mean {
    param([object]$Values)
    $numbers = @($Values)
    if ($numbers.Count -eq 0) { return $null }
    $total = 0.0
    foreach ($number in $numbers) { $total += [double]$number }
    return $total / $numbers.Count
}

function Get-MaxOf {
    param([object]$Values)
    $numbers = @($Values)
    if ($numbers.Count -eq 0) { return $null }
    $max = [double]$numbers[0]
    foreach ($number in $numbers) {
        $value = [double]$number
        if ($value -gt $max) { $max = $value }
    }
    return $max
}

# Rounds a published metric (3 decimals keeps a 0.5 median exact in JSON).
function Round-Value {
    param([object]$Value, [int]$Digits = 3)
    $number = ConvertTo-InvariantDouble $Value
    if ($null -eq $number) { return $null }
    return [Math]::Round($number, $Digits)
}

# One <metric summary> in the scorecard's vocabulary: median/mean fps, the
# median of the per-run p95/p99, the max of the run maxima, and how many
# samples each metric had (a scorecard-only spot has no p99 sample).
function New-MetricSummary {
    param([object]$Fps, [object]$P95, [object]$P99, [object]$Spike)
    $fpsValues = @(Get-PositiveNumbers $Fps)
    $p95Values = @(Get-PositiveNumbers $P95)
    $p99Values = @(Get-PositiveNumbers $P99)
    $spikeValues = @(Get-PositiveNumbers $Spike)
    [PSCustomObject]@{
        median_fps       = Round-Value (Get-Median $fpsValues) 3
        avg_fps          = Round-Value (Get-Mean $fpsValues) 3
        p95_ms           = Round-Value (Get-Median $p95Values) 3
        p99_ms           = Round-Value (Get-Median $p99Values) 3
        longest_spike_ms = Round-Value (Get-MaxOf $spikeValues) 3
        fps_samples      = $fpsValues.Count
        p95_samples      = $p95Values.Count
        p99_samples      = $p99Values.Count
        spike_samples    = $spikeValues.Count
    }
}

# Aggregates one arm's measured runs: per spot summaries in route order, plus
# the composition summary over every spot-run of every usable run. Unusable
# runs (pipeline building, no spot summary) are not samples.
function Measure-Arm {
    param([object[]]$Runs)
    $order = [System.Collections.Generic.List[string]]::new()
    $byName = @{}
    $allFps = [System.Collections.Generic.List[double]]::new()
    $allP95 = [System.Collections.Generic.List[double]]::new()
    $allP99 = [System.Collections.Generic.List[double]]::new()
    $allSpike = [System.Collections.Generic.List[double]]::new()
    $usable = 0
    foreach ($run in @($Runs)) {
        if ($null -eq $run) { continue }
        if (-not $run.Usable) { continue }
        $usable++
        foreach ($spot in @($run.Spots)) {
            if ($null -eq $spot) { continue }
            $fps = ConvertTo-InvariantDouble $spot.AvgFps
            if ($null -eq $fps -or $fps -le 0) { continue }
            $key = [string]$spot.Spot
            if (-not $byName.ContainsKey($key)) {
                $order.Add($key)
                $byName[$key] = [PSCustomObject]@{
                    Fps   = [System.Collections.Generic.List[double]]::new()
                    P95   = [System.Collections.Generic.List[double]]::new()
                    P99   = [System.Collections.Generic.List[double]]::new()
                    Spike = [System.Collections.Generic.List[double]]::new()
                }
            }
            $entry = $byName[$key]
            $entry.Fps.Add($fps)
            $allFps.Add($fps)
            $p95 = ConvertTo-InvariantDouble $spot.P95Ms
            if ($null -ne $p95 -and $p95 -gt 0) { $entry.P95.Add($p95); $allP95.Add($p95) }
            $p99 = ConvertTo-InvariantDouble $spot.P99Ms
            if ($null -ne $p99 -and $p99 -gt 0) { $entry.P99.Add($p99); $allP99.Add($p99) }
            $spike = ConvertTo-InvariantDouble $spot.MaxMs
            if ($null -ne $spike -and $spike -gt 0) { $entry.Spike.Add($spike); $allSpike.Add($spike) }
        }
    }
    $spotSummaries = @{}
    foreach ($key in $order) {
        $entry = $byName[$key]
        $spotSummaries[$key] = New-MetricSummary -Fps $entry.Fps.ToArray() -P95 $entry.P95.ToArray() -P99 $entry.P99.ToArray() -Spike $entry.Spike.ToArray()
    }
    [PSCustomObject]@{
        Runs        = $usable
        SpotOrder   = @($order.ToArray())
        Spots       = $spotSummaries
        Composition = New-MetricSummary -Fps $allFps.ToArray() -P95 $allP95.ToArray() -P99 $allP99.ToArray() -Spike $allSpike.ToArray()
    }
}

# One metric's delta: candidate against baseline in percent, with the sign
# convention of the metric (fps: + is more; ms: - is shorter) and a verdict
# that treats |delta| under the noise floor as not separable.
function Get-MetricDelta {
    param([object]$BaselineValue, [object]$CandidateValue, [bool]$LowerIsBetter, [double]$NoisePct)
    $baseline = ConvertTo-InvariantDouble $BaselineValue
    $candidate = ConvertTo-InvariantDouble $CandidateValue
    if ($null -eq $baseline -or $null -eq $candidate -or $baseline -eq 0) {
        return [PSCustomObject]@{ pct = $null; verdict = 'no baseline' }
    }
    $pct = [Math]::Round((($candidate - $baseline) / [Math]::Abs($baseline)) * 100.0, 2)
    $better = if ($LowerIsBetter) { $pct -lt 0 } else { $pct -gt 0 }
    $verdict = if ([Math]::Abs($pct) -lt $NoisePct) { 'within noise' } elseif ($better) { 'improved' } else { 'regressed' }
    return [PSCustomObject]@{ pct = $pct; verdict = $verdict }
}

# The five deltas of one comparison, keyed like the metric vocabulary.
function Get-MetricDeltaSet {
    param([object]$BaselineSummary, [object]$CandidateSummary, [double]$NoisePct)
    $baseline = $BaselineSummary
    $candidate = $CandidateSummary
    if ($null -eq $baseline) { $baseline = [PSCustomObject]@{} }
    if ($null -eq $candidate) { $candidate = [PSCustomObject]@{} }
    [PSCustomObject]@{
        median_fps = Get-MetricDelta (Get-SummaryValue $baseline 'median_fps') (Get-SummaryValue $candidate 'median_fps') $false $NoisePct
        avg_fps = Get-MetricDelta (Get-SummaryValue $baseline 'avg_fps') (Get-SummaryValue $candidate 'avg_fps') $false $NoisePct
        p95_ms = Get-MetricDelta (Get-SummaryValue $baseline 'p95_ms') (Get-SummaryValue $candidate 'p95_ms') $true $NoisePct
        p99_ms = Get-MetricDelta (Get-SummaryValue $baseline 'p99_ms') (Get-SummaryValue $candidate 'p99_ms') $true $NoisePct
        longest_spike_ms = Get-MetricDelta (Get-SummaryValue $baseline 'longest_spike_ms') (Get-SummaryValue $candidate 'longest_spike_ms') $true $NoisePct
    }
}

# A field of a scorecard object by name, for both PSCustomObject and hashtable.
function Get-SummaryValue {
    param([object]$Object, [string]$Name)
    if ($null -eq $Object) { return $null }
    if ($Object -is [System.Collections.IDictionary]) { return $Object[$Name] }
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) { return $null }
    return $property.Value
}

# Invariant display formatting: the scorecard is a published artifact, so its
# decimal separator must not follow the machine's locale.
function Format-Number {
    param([object]$Value, [int]$Digits = 2)
    $number = ConvertTo-InvariantDouble $Value
    if ($null -eq $number) { return '-' }
    $pattern = '{0:0.' + ('0' * $Digits) + '}'
    if ($Digits -le 0) { $pattern = '{0:0}' }
    $culture = [System.Globalization.CultureInfo]::InvariantCulture
    return [string]::Format($culture, $pattern, $number)
}

function Format-DeltaPct {
    param([object]$Delta)
    if ($null -eq $Delta) { return '-' }
    $pct = ConvertTo-InvariantDouble (Get-SummaryValue $Delta 'pct')
    if ($null -eq $pct) { return '-' }
    if ([Math]::Abs($pct) -lt 0.005) { $pct = 0.0 }
    $culture = [System.Globalization.CultureInfo]::InvariantCulture
    return [string]::Format($culture, '{0:+0.00;-0.00;0.00}', $pct) + '%'
}

function Format-Verdict {
    param([object]$Delta)
    if ($null -eq $Delta) { return '-' }
    $verdict = Get-SummaryValue $Delta 'verdict'
    if ($null -eq $verdict) { return '-' }
    return [string]$verdict
}

# A published run row (runs[] in scorecard.json) from an internal run record.
function ConvertTo-PublishedRun {
    param([object]$Run)
    $spots = [System.Collections.Generic.List[object]]::new()
    foreach ($spot in @($Run.Spots)) {
        if ($null -eq $spot) { continue }
        $spots.Add([PSCustomObject]@{
            spot             = $spot.Spot
            seconds          = $spot.Seconds
            frames           = $spot.Frames
            avg_fps          = $spot.AvgFps
            p1_low           = $spot.P1Low
            p95_ms           = $spot.P95Ms
            p99_ms           = $spot.P99Ms
            longest_spike_ms = $spot.MaxMs
            gt50             = $spot.Gt50
            gt100            = $spot.Gt100
        })
    }
    $health = $Run.Health
    [PSCustomObject]@{
        arm      = $Run.Arm
        run      = $Run.Index
        usable   = [bool]$Run.Usable
        complete = [bool]$Run.Complete
        why      = $Run.Why
        log      = $Run.Log
        health   = [PSCustomObject]@{
            fresh          = Get-SummaryValue $health 'Fresh'
            pipe_making    = Get-SummaryValue $health 'PipeMaking'
            compile_waits  = Get-SummaryValue $health 'CompileWaits'
            slow_pipelines = Get-SummaryValue $health 'SlowPipelines'
            screen_waits   = Get-SummaryValue $health 'ScreenWaits'
        }
        spots    = @($spots.ToArray())
    }
}

# The inverse of ConvertTo-PublishedRun, for -ParseOnly: a published runs[] row
# back into the internal record Measure-Arm consumes.
function ConvertFrom-PublishedRun {
    param([object]$Row)
    $spots = [System.Collections.Generic.List[object]]::new()
    foreach ($raw in @($Row.spots)) {
        if ($null -eq $raw) { continue }
        $spot = New-SpotMeasurement ([string]$raw.spot)
        $spot.Seconds = ConvertTo-InvariantDouble $raw.seconds
        $spot.Frames = ConvertTo-InvariantInt $raw.frames
        $spot.AvgFps = ConvertTo-InvariantDouble $raw.avg_fps
        $spot.P1Low = ConvertTo-InvariantDouble $raw.p1_low
        $spot.P95Ms = ConvertTo-InvariantDouble $raw.p95_ms
        $spot.P99Ms = ConvertTo-InvariantDouble $raw.p99_ms
        $spot.MaxMs = ConvertTo-InvariantDouble $raw.longest_spike_ms
        $spot.Gt50 = ConvertTo-InvariantInt $raw.gt50
        $spot.Gt100 = ConvertTo-InvariantInt $raw.gt100
        $spots.Add($spot)
    }
    $health = [PSCustomObject]@{
        Fresh = -1
        PipeMaking = 0
        CompileWaits = 0
        SlowPipelines = 0
        ScreenWaits = 0
    }
    if ($null -ne $Row.health) {
        $fresh = ConvertTo-InvariantInt $Row.health.fresh
        if ($null -eq $fresh) { $fresh = -1 }
        $health = [PSCustomObject]@{
            Fresh         = $fresh
            PipeMaking    = ConvertTo-InvariantInt $Row.health.pipe_making
            CompileWaits  = ConvertTo-InvariantInt $Row.health.compile_waits
            SlowPipelines = ConvertTo-InvariantInt $Row.health.slow_pipelines
            ScreenWaits   = ConvertTo-InvariantInt $Row.health.screen_waits
        }
    }
    [PSCustomObject]@{
        Arm      = [string]$Row.arm
        Index    = ConvertTo-InvariantInt $Row.run
        Usable   = [bool]$Row.usable
        Complete = [bool]$Row.complete
        Why      = if ($null -ne $Row.why) { [string]$Row.why } else { $null }
        Log      = if ($null -ne $Row.log) { [string]$Row.log } else { $null }
        Health   = $health
        Spots    = @($spots.ToArray())
    }
}

# The warnings a composition carries: every left-out run with its reason, an
# arm with nothing usable, and an unbalanced run order (the same confound
# scripts\ab.ps1 warns about).
function Get-BatchWarnings {
    param([object[]]$Runs, [int]$PlannedRuns)
    $warnings = [System.Collections.Generic.List[string]]::new()
    $measured = @($Runs | Where-Object { $null -ne $_ })
    foreach ($run in $measured) {
        if (-not $run.Usable) {
            $warnings.Add("run $($run.Index) $($run.Arm) left out of the scorecard: $($run.Why)")
        } elseif (-not $run.Complete) {
            $warnings.Add("run $($run.Index) $($run.Arm) has no BENCH_COMPLETE in the log: the route may not have finished")
        }
    }
    foreach ($armName in @('baseline', 'candidate')) {
        $armRuns = @($measured | Where-Object { $_.Arm -eq $armName })
        $usable = @($armRuns | Where-Object { $_.Usable }).Count
        if ($usable -eq 0) {
            $warnings.Add("${armName}: no usable measured run; nothing to aggregate for that arm")
        }
    }
    if ($PlannedRuns % 2 -ne 0) {
        $warnings.Add("an odd number of measured runs ($PlannedRuns): the arm that runs first in a pair gets one more first run; add a run to balance the order")
    }
    return @($warnings.ToArray())
}

# How many measured spot-run samples the published scorecard holds. Zero means
# no usable run at all: the artifact is still published (with its warnings) so
# the failed composition can be inspected, but the script exits nonzero.
function Get-ScorecardSampleCount {
    param([object]$Scorecard)
    $baseline = Get-SummaryValue (Get-SummaryValue $Scorecard 'composition') 'baseline'
    $candidate = Get-SummaryValue (Get-SummaryValue $Scorecard 'composition') 'candidate'
    $count = 0
    $baselineSamples = ConvertTo-InvariantInt (Get-SummaryValue $baseline 'fps_samples')
    if ($null -ne $baselineSamples) { $count += $baselineSamples }
    $candidateSamples = ConvertTo-InvariantInt (Get-SummaryValue $candidate 'fps_samples')
    if ($null -ne $candidateSamples) { $count += $candidateSamples }
    return $count
}

# The published scorecard: settings/arms/machine + the measured runs, aggregated
# into per-spot rows and the composition row with their deltas. This is what
# scorecard.json is; -ParseOnly rebuilds it from the previous scorecard's runs[].
function New-BatchScorecard {
    param(
        [string]$Tag,
        [object]$Settings,
        [object]$Arms,
        [object]$Machine,
        [object[]]$Runs,
        [double]$NoisePct,
        [object[]]$Warnings
    )
    $baselineRuns = @($Runs | Where-Object { $_.Arm -eq 'baseline' })
    $candidateRuns = @($Runs | Where-Object { $_.Arm -eq 'candidate' })
    $baseline = Measure-Arm $baselineRuns
    $candidate = Measure-Arm $candidateRuns

    $spotOrder = [System.Collections.Generic.List[string]]::new()
    foreach ($name in @($baseline.SpotOrder)) { if (-not $spotOrder.Contains($name)) { $spotOrder.Add($name) } }
    foreach ($name in @($candidate.SpotOrder)) { if (-not $spotOrder.Contains($name)) { $spotOrder.Add($name) } }
    $spotRows = [System.Collections.Generic.List[object]]::new()
    foreach ($name in $spotOrder) {
        $baselineSpot = $null
        if ($baseline.Spots.ContainsKey($name)) { $baselineSpot = $baseline.Spots[$name] }
        $candidateSpot = $null
        if ($candidate.Spots.ContainsKey($name)) { $candidateSpot = $candidate.Spots[$name] }
        $delta = $null
        if ($null -ne $baselineSpot -and $null -ne $candidateSpot) {
            $delta = Get-MetricDeltaSet -BaselineSummary $baselineSpot -CandidateSummary $candidateSpot -NoisePct $NoisePct
        }
        $spotRows.Add([PSCustomObject]@{
            spot      = $name
            baseline  = $baselineSpot
            candidate = $candidateSpot
            delta     = $delta
        })
    }

    $publishedRuns = [System.Collections.Generic.List[object]]::new()
    foreach ($run in @($Runs)) {
        if ($null -eq $run) { continue }
        $publishedRuns.Add((ConvertTo-PublishedRun $run))
    }

    [PSCustomObject]@{
        schema = 'revictory.batch.scorecard/1'
        generated = (Get-Date).ToString('o')
        tag = $Tag
        metric_vocabulary = [PSCustomObject]@{
            median_fps       = 'median of the per-run average fps over the usable runs (per spot) or over every spot-run of the usable runs (composition row)'
            avg_fps          = 'mean of the per-run average fps, same sample set as median_fps'
            p95_ms           = 'median of the per-run 95th-percentile frame times from BENCH_SPOT_END (ms)'
            p99_ms           = 'median of the per-run 99th-percentile frame times from BENCH_SPOT_END (ms); absent from bench.ps1 scorecards, so filled from the log'
            longest_spike_ms = 'longest single frame time of any usable run: max of the per-run BENCH_SPOT_END max_ms (ms)'
            delta            = '(candidate - baseline) / baseline * 100; positive fps is more fps, negative ms is shorter frames; |delta| under noise_pct is within noise'
        }
        source = [PSCustomObject]@{
            runner         = 'scripts/batch.ps1'
            run_scorecards = 'scripts/bench.ps1 -Report per-run .scorecard.json (generated/log/gpu/driver/spots[].{spot,seconds,frames,avg_fps,fps,frame_ms,...})'
            spot_summaries = 'play log BENCH_SPOT_END (elapsed_s, frames, avg_fps, p1_low, p95_ms, p99_ms, max_ms, gt50, gt100) and BENCH_COMPLETE; no new game data'
        }
        settings = $Settings
        arms = $Arms
        machine = $Machine
        composition = [PSCustomObject]@{
            baseline = $baseline.Composition
            candidate = $candidate.Composition
            delta = Get-MetricDeltaSet -BaselineSummary $baseline.Composition -CandidateSummary $candidate.Composition -NoisePct $NoisePct
        }
        spots = @($spotRows.ToArray())
        runs = @($publishedRuns.ToArray())
        warnings = @($Warnings)
    }
}

# The published scorecard as the markdown the batch is reviewed on.
function Format-ScorecardMarkdown {
    param([object]$Scorecard)
    $lines = [System.Collections.Generic.List[string]]::new()
    $settings = $Scorecard.settings
    $composition = $Scorecard.composition
    $lines.Add("# Release batch composition - $($Scorecard.tag)")
    $lines.Add('')
    $lines.Add("Generated: $($Scorecard.generated)")
    $lines.Add('')
    $configText = 'default route (saved bookmarks or builtin:cruise)'
    $config = Get-SummaryValue $settings 'config'
    if ($config) { $configText = "``$config``" }
    $lines.Add("- Title executable: ``$(Get-SummaryValue $settings 'exe')``")
    $lines.Add("- Build profile: ``$(Get-SummaryValue $settings 'build')``")
    $lines.Add("- Route config: $configText")
    $lines.Add("- Runs: $(Get-SummaryValue $settings 'runs') measured per arm (+ $(Get-SummaryValue $settings 'warm_runs') warm-up per arm), noise floor +/-$(Get-SummaryValue $settings 'noise_pct')%")
    if (Get-SummaryValue $settings 'quick') { $lines.Add("- Quick gate: one run per arm, no warm-up - a go/no-go filter, not a published number (AGENTS.md)") }
    foreach ($armName in @('baseline', 'candidate')) {
        $arm = Get-SummaryValue $Scorecard.arms $armName
        $armRuns = @($Scorecard.runs | Where-Object { $_.arm -eq $armName })
        $usable = @($armRuns | Where-Object { $_.usable }).Count
        $switchText = '-'
        $switches = Get-SummaryValue $arm 'switches'
        if ($null -ne $switches) {
            $pairs = @($switches.PSObject.Properties | ForEach-Object { "$($_.Name)=$($_.Value)" })
            if ($pairs.Count -gt 0) { $switchText = $pairs -join ', ' }
        }
        $ref = Get-SummaryValue $arm 'ref'
        if (-not $ref) { $ref = '-' }
        $lines.Add("- ${armName}: $(Get-SummaryValue $arm 'label') (``$(Get-SummaryValue $arm 'victory')``, ref ``$ref``, switches: $switchText) - usable $usable/$($armRuns.Count)")
    }
    $machine = $Scorecard.machine
    if ($null -ne $machine) {
        $lines.Add("- Machine: $(Get-SummaryValue $machine 'gpu') (driver $(Get-SummaryValue $machine 'driver'))")
    }
    $lines.Add('')
    $lines.Add('## Composition')
    $lines.Add('')
    $lines.Add('| metric | baseline | candidate | delta | verdict |')
    $lines.Add('| --- | --- | --- | --- | --- |')
    foreach ($metric in @(
            @('median fps', 'median_fps'),
            @('avg fps', 'avg_fps'),
            @('p95 ms', 'p95_ms'),
            @('p99 ms', 'p99_ms'),
            @('longest spike ms', 'longest_spike_ms'))) {
        $key = $metric[1]
        $baselineValue = Get-SummaryValue (Get-SummaryValue $composition 'baseline') $key
        $candidateValue = Get-SummaryValue (Get-SummaryValue $composition 'candidate') $key
        $delta = Get-SummaryValue (Get-SummaryValue $composition 'delta') $key
        $lines.Add("| $($metric[0]) | $(Format-Number $baselineValue 2) | $(Format-Number $candidateValue 2) | $(Format-DeltaPct $delta) | $(Format-Verdict $delta) |")
    }
    $lines.Add('')
    $lines.Add('## Per spot - fps')
    $lines.Add('')
    $lines.Add('| spot | median fps baseline | median fps candidate | delta | avg fps baseline | avg fps candidate | delta |')
    $lines.Add('| --- | --- | --- | --- | --- | --- | --- |')
    foreach ($row in @($Scorecard.spots)) {
        $baselineSpot = $row.baseline
        $candidateSpot = $row.candidate
        $delta = $row.delta
        $medianDelta = Get-SummaryValue $delta 'median_fps'
        $avgDelta = Get-SummaryValue $delta 'avg_fps'
        $lines.Add("| $($row.spot) | $(Format-Number (Get-SummaryValue $baselineSpot 'median_fps') 2) | $(Format-Number (Get-SummaryValue $candidateSpot 'median_fps') 2) | $(Format-DeltaPct $medianDelta) | $(Format-Number (Get-SummaryValue $baselineSpot 'avg_fps') 2) | $(Format-Number (Get-SummaryValue $candidateSpot 'avg_fps') 2) | $(Format-DeltaPct $avgDelta) |")
    }
    $lines.Add('')
    $lines.Add('## Per spot - frame times (ms)')
    $lines.Add('')
    $lines.Add('| spot | p95 baseline | p95 candidate | delta | p99 baseline | p99 candidate | delta | longest spike baseline | longest spike candidate | delta |')
    $lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')
    foreach ($row in @($Scorecard.spots)) {
        $baselineSpot = $row.baseline
        $candidateSpot = $row.candidate
        $delta = $row.delta
        $lines.Add("| $($row.spot) | $(Format-Number (Get-SummaryValue $baselineSpot 'p95_ms') 2) | $(Format-Number (Get-SummaryValue $candidateSpot 'p95_ms') 2) | $(Format-DeltaPct (Get-SummaryValue $delta 'p95_ms')) | $(Format-Number (Get-SummaryValue $baselineSpot 'p99_ms') 2) | $(Format-Number (Get-SummaryValue $candidateSpot 'p99_ms') 2) | $(Format-DeltaPct (Get-SummaryValue $delta 'p99_ms')) | $(Format-Number (Get-SummaryValue $baselineSpot 'longest_spike_ms') 2) | $(Format-Number (Get-SummaryValue $candidateSpot 'longest_spike_ms') 2) | $(Format-DeltaPct (Get-SummaryValue $delta 'longest_spike_ms')) |")
    }
    $lines.Add('')
    $lines.Add('## Runs')
    $lines.Add('')
    $lines.Add('| run | arm | usable | complete | spots | note |')
    $lines.Add('| --- | --- | --- | --- | --- | --- |')
    foreach ($run in @($Scorecard.runs)) {
        $usable = if ($run.usable) { 'yes' } else { 'no' }
        $complete = if ($run.complete) { 'yes' } else { 'no' }
        $note = if ($run.why) { $run.why } else { '' }
        $lines.Add("| $($run.run) | $($run.arm) | $usable | $complete | $(@($run.spots).Count) | $note |")
    }
    if (@($Scorecard.warnings).Count -gt 0) {
        $lines.Add('')
        $lines.Add('## Warnings')
        $lines.Add('')
        foreach ($warning in @($Scorecard.warnings)) { $lines.Add("- $warning") }
    }
    $lines.Add('')
    $lines.Add('## Metric vocabulary')
    $lines.Add('')
    foreach ($name in @('median_fps', 'avg_fps', 'p95_ms', 'p99_ms', 'longest_spike_ms', 'delta')) {
        $lines.Add("- ``$name``: $(Get-SummaryValue $Scorecard.metric_vocabulary $name)")
    }
    return ($lines -join "`n") + "`n"
}

# Writes a text file as UTF-8 without a BOM (the published artifact is read by
# both scopes and diffed by tools that should not see one).
function Write-TextFile {
    param([string]$Path, [string]$Text)
    $encoding = [System.Text.UTF8Encoding]::new($false)
    [System.IO.File]::WriteAllText($Path, $Text, $encoding)
}

# Publishes scorecard.json + scorecard.md under runs\batch-<tag> and returns
# their paths.
function Publish-BatchScorecard {
    param([object]$Scorecard, [string]$OutDir)
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    $jsonPath = Join-Path $OutDir 'scorecard.json'
    $markdownPath = Join-Path $OutDir 'scorecard.md'
    $json = $Scorecard | ConvertTo-Json -Depth 10
    Write-TextFile $jsonPath $json
    Write-TextFile $markdownPath (Format-ScorecardMarkdown $Scorecard)
    [PSCustomObject]@{ Json = $jsonPath; Markdown = $markdownPath }
}

# The console table of a published scorecard, in the metric vocabulary.
function Write-ScorecardSummary {
    param([object]$Scorecard, [object]$Paths)
    $composition = $Scorecard.composition
    Write-Host ''
    Write-Host "Release batch composition: $($Scorecard.tag)" -ForegroundColor Cyan
    Write-Host "  $($Paths.Json)"
    Write-Host "  $($Paths.Markdown)"
    Write-Host ''
    Write-Host 'Composition (all spot-runs of the usable runs):' -ForegroundColor Cyan
    $rows = @(
        [PSCustomObject]@{ Metric = 'median fps'; Baseline = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'baseline') 'median_fps') 2; Candidate = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'candidate') 'median_fps') 2; Delta = Format-DeltaPct (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'median_fps'); Verdict = Format-Verdict (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'median_fps') }
        [PSCustomObject]@{ Metric = 'avg fps'; Baseline = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'baseline') 'avg_fps') 2; Candidate = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'candidate') 'avg_fps') 2; Delta = Format-DeltaPct (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'avg_fps'); Verdict = Format-Verdict (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'avg_fps') }
        [PSCustomObject]@{ Metric = 'p95 ms'; Baseline = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'baseline') 'p95_ms') 2; Candidate = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'candidate') 'p95_ms') 2; Delta = Format-DeltaPct (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'p95_ms'); Verdict = Format-Verdict (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'p95_ms') }
        [PSCustomObject]@{ Metric = 'p99 ms'; Baseline = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'baseline') 'p99_ms') 2; Candidate = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'candidate') 'p99_ms') 2; Delta = Format-DeltaPct (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'p99_ms'); Verdict = Format-Verdict (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'p99_ms') }
        [PSCustomObject]@{ Metric = 'longest spike ms'; Baseline = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'baseline') 'longest_spike_ms') 2; Candidate = Format-Number (Get-SummaryValue (Get-SummaryValue $composition 'candidate') 'longest_spike_ms') 2; Delta = Format-DeltaPct (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'longest_spike_ms'); Verdict = Format-Verdict (Get-SummaryValue (Get-SummaryValue $composition 'delta') 'longest_spike_ms') }
    )
    $rows | Format-Table -AutoSize

    if (@($Scorecard.spots).Count -gt 0) {
        Write-Host 'Per spot - fps:' -ForegroundColor Cyan
        $fpsRows = foreach ($row in @($Scorecard.spots)) {
            [PSCustomObject]@{
                Spot = $row.spot
                'median A' = Format-Number (Get-SummaryValue $row.baseline 'median_fps') 2
                'median B' = Format-Number (Get-SummaryValue $row.candidate 'median_fps') 2
                'delta median' = Format-DeltaPct (Get-SummaryValue $row.delta 'median_fps')
                'avg A' = Format-Number (Get-SummaryValue $row.baseline 'avg_fps') 2
                'avg B' = Format-Number (Get-SummaryValue $row.candidate 'avg_fps') 2
                'delta avg' = Format-DeltaPct (Get-SummaryValue $row.delta 'avg_fps')
            }
        }
        $fpsRows | Format-Table -AutoSize
        Write-Host 'Per spot - frame times (ms):' -ForegroundColor Cyan
        $tailRows = foreach ($row in @($Scorecard.spots)) {
            [PSCustomObject]@{
                Spot = $row.spot
                'p95 A' = Format-Number (Get-SummaryValue $row.baseline 'p95_ms') 2
                'p95 B' = Format-Number (Get-SummaryValue $row.candidate 'p95_ms') 2
                'delta p95' = Format-DeltaPct (Get-SummaryValue $row.delta 'p95_ms')
                'p99 A' = Format-Number (Get-SummaryValue $row.baseline 'p99_ms') 2
                'p99 B' = Format-Number (Get-SummaryValue $row.candidate 'p99_ms') 2
                'delta p99' = Format-DeltaPct (Get-SummaryValue $row.delta 'p99_ms')
                'spike A' = Format-Number (Get-SummaryValue $row.baseline 'longest_spike_ms') 2
                'spike B' = Format-Number (Get-SummaryValue $row.candidate 'longest_spike_ms') 2
                'delta spike' = Format-DeltaPct (Get-SummaryValue $row.delta 'longest_spike_ms')
            }
        }
        $tailRows | Format-Table -AutoSize
    }
    if (@($Scorecard.warnings).Count -gt 0) {
        Write-Host 'Warnings:' -ForegroundColor Yellow
        foreach ($warning in @($Scorecard.warnings)) { Write-Host "  $warning" -ForegroundColor Yellow }
    }
}

# A -DryRun command line for one run (no game involved: it only formats).
function Get-BenchCommandText {
    param(
        [string]$TitleExe,
        [string]$VictoryPath,
        [string]$BuildProfile,
        [string]$ConfigPath,
        [string]$GpuName,
        [hashtable]$Switches,
        [string]$LogPath
    )
    $bits = @('scripts\bench.ps1')
    if ($TitleExe) { $bits += @('-Exe', (Quote-Arg $TitleExe)) }
    if ($VictoryPath) { $bits += @('-Victory', (Quote-Arg $VictoryPath)) }
    $bits += @('-Build', $BuildProfile)
    if ($ConfigPath) { $bits += @('-Config', (Quote-Arg $ConfigPath)) }
    if ($GpuName) { $bits += @('-Gpu', (Quote-Arg $GpuName)) }
    $bits += @('-Report')
    $pairs = [System.Collections.Generic.List[string]]::new()
    if ($null -ne $Switches) {
        foreach ($key in ($Switches.Keys | Sort-Object)) {
            $pairs.Add("'$key' = $(Quote-Arg ([string]$Switches[$key]))")
        }
    }
    if ($LogPath) { $pairs.Add("'VICTORY_LOG_FILE' = $(Quote-Arg $LogPath)") }
    $bits += @('-More', ('@{ ' + ($pairs -join '; ') + ' }'))
    return ($bits -join ' ')
}

# One bench.ps1 run for one arm: launch it, let bench.ps1 -Report parse the log,
# read the log and scorecard, and return the internal run record. No metric is
# invented here: the run record is only what the two existing artifacts say.
function Invoke-BatchRun {
    param(
        [object]$Context,
        [object]$Arm,
        [string]$Name,
        [int]$Index,
        [bool]$Measured
    )
    $logFile = Join-Path $Context.LogDir ("play-batch-$Name.log")
    if (Test-Path -LiteralPath $logFile) { Remove-Item -LiteralPath $logFile -Force }
    $more = @{}
    foreach ($key in $Context.CommonMore.Keys) { $more[$key] = $Context.CommonMore[$key] }
    if ($null -ne $Arm.switches) {
        foreach ($property in $Arm.switches.PSObject.Properties) { $more[$property.Name] = [string]$property.Value }
    }
    $more['VICTORY_LOG_FILE'] = $logFile
    $params = @{ Exe = $Context.Exe; Build = $Context.Build; Report = $true; More = $more }
    if ($Arm.victory) { $params['Victory'] = $Arm.victory }
    if ($Context.Config) { $params['Config'] = $Context.Config }
    if ($Context.Gpu) { $params['Gpu'] = $Context.Gpu }
    $consoleFile = Join-Path $Context.OutDir "$Name.txt"
    & $Context.Bench @params *>&1 | Tee-Object -FilePath $consoleFile

    # bench.ps1's own post-run parse looks in LOCALAPPDATA; with the log kept in
    # the artifact folder, parse the log this run named (as scripts\ab.ps1 does).
    $scorecardPath = $null
    if (Test-Path -LiteralPath $logFile) {
        $parseFile = Join-Path $Context.OutDir "$Name-parse.txt"
        $parseOutput = & $Context.Bench -LogPath $logFile -Report *>&1 | Tee-Object -FilePath $parseFile
        $parseText = ($parseOutput | Out-String)
        if ($parseText -match 'Scorecard:\s*(.+\.json)') { $scorecardPath = $Matches[1].Trim() }
    }
    if (-not $scorecardPath) {
        $guess = [System.IO.Path]::ChangeExtension($logFile, '.scorecard.json')
        if (Test-Path -LiteralPath $guess) { $scorecardPath = $guess }
    }
    $scorecard = $null
    if ($scorecardPath -and (Test-Path -LiteralPath $scorecardPath)) {
        $scorecard = Get-Content -Raw -LiteralPath $scorecardPath | ConvertFrom-Json
        Copy-Item -LiteralPath $scorecardPath -Destination (Join-Path $Context.OutDir "$Name.scorecard.json") -Force
    }

    $logText = ''
    if (Test-Path -LiteralPath $logFile) { $logText = Get-Content -Raw -LiteralPath $logFile }
    $health = Get-RunHealth $logText
    $logRun = Read-BenchLog $logText
    $scoreSpots = @(Read-BenchScorecard $scorecard)
    $spots = @(Merge-SpotMeasurements -LogSpots $logRun.Spots -ScorecardSpots $scoreSpots)
    $usableSpots = @($spots | Where-Object { $null -ne $_.AvgFps -and $_.AvgFps -gt 0 }).Count
    $measurable = Test-RunMeasurable $health $Context.MaxFreshPipelines
    $whyParts = @()
    if (-not $measurable.Ok) { $whyParts += $measurable.Reason }
    if ($usableSpots -eq 0) { $whyParts += 'no spot summary in the log or scorecard' }
    if ($Arm -eq 'candidate') {
        $treatmentWhy = Test-TreatmentApplied $logText $Context.RequireCandidateLine
        if ($treatmentWhy) { $whyParts += $treatmentWhy }
    }
    $usable = $Measured -and ($whyParts.Count -eq 0)
    $why = $null
    if ($whyParts.Count -gt 0) { $why = $whyParts -join '; ' }
    $machine = $null
    if ($null -ne $scorecard -and ($scorecard.gpu -or $scorecard.driver)) {
        $machine = [PSCustomObject]@{ gpu = $scorecard.gpu; driver = $scorecard.driver }
    }
    [PSCustomObject]@{
        Arm      = $Arm.name
        Index    = $Index
        Usable   = $usable
        Complete = [bool]$logRun.Complete
        Why      = $why
        Log      = $logFile
        Machine  = $machine
        Health   = [PSCustomObject]@{
            Fresh         = $health.Fresh
            PipeMaking    = $health.PipeMaking
            CompileWaits  = $health.CompileWaits
            SlowPipelines = $health.SlowPipelines
            ScreenWaits   = $health.ScreenWaits
        }
        Spots    = @($spots)
    }
}

# --------------------------------------------------------------- -SelfTest --

function Add-SelfCheck {
    param([System.Collections.Generic.List[object]]$Checks, [string]$Name, [scriptblock]$Body)
    try {
        $ok = [bool](& $Body)
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $ok; Error = $null })
    } catch {
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $false; Error = $_.Exception.Message })
    }
}

function New-TestSpot {
    param([string]$Name, [double]$Fps, [double]$P95, [double]$P99, [double]$MaxMs)
    [PSCustomObject]@{
        Spot = $Name
        Seconds = 10.0
        Frames = [int]($Fps * 10)
        AvgFps = $Fps
        P1Low = $null
        P95Ms = $P95
        P99Ms = $P99
        MaxMs = $MaxMs
        Gt50 = $null
        Gt100 = $null
    }
}

function New-TestRun {
    param([string]$Arm, [int]$Index, [object[]]$Spots, [bool]$Usable = $true, [bool]$Complete = $true)
    [PSCustomObject]@{
        Arm = $Arm
        Index = $Index
        Usable = $Usable
        Complete = $Complete
        Why = $null
        Log = "C:\runs\batch-selftest\logs\play-batch-run$Index-$Arm.log"
        Machine = [PSCustomObject]@{ gpu = 'SelfTest GPU'; driver = '0.0.0.0' }
        Health = [PSCustomObject]@{ Fresh = 0; PipeMaking = 0; CompileWaits = 0; SlowPipelines = 0; ScreenWaits = 0 }
        Spots = @($Spots)
    }
}

function Invoke-SelfTest {
    $checks = [System.Collections.Generic.List[object]]::new()

    # --- parsing geometry: the log's BENCH_SPOT_END --------------------------
    $log = @'
2026-12-09T10:00:00Z INFO victory_hle::bench: BENCH_SPOT_START spot=spawn_idle seconds=10 frames_start=100 x=1 y=2 z=3
2026-12-09T10:00:10Z INFO victory_hle::bench: BENCH_SPOT_END spot=spawn_idle elapsed_s=10.00 frames=600 avg_fps=60.00 p1_low=45.00 p95_ms=20.0 p99_ms=30.0 max_ms=120.0 gt50=1 gt100=0
2026-12-09T10:00:12Z INFO victory_hle::bench: BENCH_SPOT_START spot=cruise_out seconds=15 frames_start=700 x=4 y=5 z=6
2026-12-09T10:00:27Z INFO victory_hle::bench: BENCH_SPOT_END spot=cruise_out elapsed_s=15.00 frames=600 avg_fps=40.00 p1_low=25.00 p95_ms=40.0 p99_ms=60.0 max_ms=200.0 gt50=4 gt100=1
2026-12-09T10:00:28Z INFO victory_hle::bench: BENCH_COMPLETE: all steps finished
'@
    $logRun = Read-BenchLog $log
    Add-SelfCheck $checks 'the log parser reads every BENCH_SPOT_END field' {
        $spot = @($logRun.Spots)[0]
        ($logRun.Spots.Count -eq 2) -and
        ($spot.Spot -eq 'spawn_idle') -and
        ($spot.AvgFps -eq 60.0) -and ($spot.P95Ms -eq 20.0) -and
        ($spot.P99Ms -eq 30.0) -and ($spot.MaxMs -eq 120.0) -and
        ($spot.Seconds -eq 10.0) -and ($spot.Frames -eq 600) -and
        ($spot.Gt50 -eq 1) -and ($spot.Gt100 -eq 0)
    }
    Add-SelfCheck $checks 'BENCH_COMPLETE is read from the log' { $logRun.Complete }
    Add-SelfCheck $checks 'a quoted spot name is unquoted' {
        $quoted = Read-BenchLog 'BENCH_SPOT_END spot="spawn idle" avg_fps=60.0 p95_ms=20.0 p99_ms=30.0 max_ms=100.0'
        (@($quoted.Spots).Count -eq 1) -and (@($quoted.Spots)[0].Spot -eq 'spawn idle')
    }

    # --- parsing geometry: bench.ps1's per-run scorecard ---------------------
    $scorecardJson = '{"generated":"2026-12-09T10:00:00Z","log":"C:\\logs\\play-bench.log","gpu":"SelfTest GPU","driver":"1.2.3","spots":[{"spot":"spawn_idle","seconds":10.0,"frames":600,"avg_fps":58.5,"fps":{"count":600,"avg":58.5,"min":40.0,"max":70.0,"p95":52.0},"frame_ms":{"count":600,"avg":17.1,"min":14.2,"max":130.0,"p95":21.0},"prep_ms":null,"draws":null}]}' | ConvertFrom-Json
    $scoreSpots = @(Read-BenchScorecard $scorecardJson)
    Add-SelfCheck $checks 'the scorecard parser reads spot/fps/frame_ms and has no p99' {
        ($scoreSpots.Count -eq 1) -and
        ($scoreSpots[0].Spot -eq 'spawn_idle') -and
        ($scoreSpots[0].AvgFps -eq 58.5) -and
        ($scoreSpots[0].P95Ms -eq 21.0) -and
        ($scoreSpots[0].MaxMs -eq 130.0) -and
        ($null -eq $scoreSpots[0].P99Ms)
    }

    # --- merge geometry: the log wins, the scorecard fills, both spots stay --
    Add-SelfCheck $checks 'the log summary overrides the scorecard and fills p99/longest spike' {
        $merged = @(Merge-SpotMeasurements -LogSpots $logRun.Spots -ScorecardSpots $scoreSpots)
        $spot = @($merged | Where-Object { $_.Spot -eq 'spawn_idle' })[0]
        ($merged.Count -eq 2) -and
        ($spot.AvgFps -eq 60.0) -and ($spot.P95Ms -eq 20.0) -and
        ($spot.P99Ms -eq 30.0) -and ($spot.MaxMs -eq 120.0)
    }
    Add-SelfCheck $checks 'a scorecard-only spot is kept and a log-only spot is added' {
        $merged = @(Merge-SpotMeasurements -LogSpots @() -ScorecardSpots $scoreSpots)
        ($merged.Count -eq 1) -and ($merged[0].Spot -eq 'spawn_idle')
        $merged2 = @(Merge-SpotMeasurements -LogSpots $logRun.Spots -ScorecardSpots @())
        ($merged2.Count -eq 2)
    }

    # --- aggregation geometry ------------------------------------------------
    Add-SelfCheck $checks 'the median handles odd, even, single and unsorted input' {
        ((Get-Median @(1.0, 2.0, 3.0)) -eq 2.0) -and
        ((Get-Median @(1.0, 2.0, 3.0, 4.0)) -eq 2.5) -and
        ((Get-Median @(7.5)) -eq 7.5) -and
        ((Get-Median @(5.0, 1.0, 3.0)) -eq 3.0)
    }
    Add-SelfCheck $checks 'the mean and max handle empty input as no sample' {
        ($null -eq (Get-Mean @())) -and ($null -eq (Get-MaxOf @())) -and ($null -eq (Get-Median @()))
    }

    $testSettings = [PSCustomObject]@{
        exe = 'C:\game\game_scarlett_master.exe'
        build = 'diag'
        config = $null
        gpu = $null
        runs = 3
        warm_runs = 1
        max_fresh_pipelines = 5
        noise_pct = 0.5
        out_dir = 'runs\batch-selftest'
        log_dir = 'runs\batch-selftest\logs'
    }
    $testArms = [PSCustomObject]@{
        baseline = [PSCustomObject]@{ name = 'baseline'; label = 'main'; victory = 'C:\builds\main\victory.exe'; ref = 'dd307da3'; switches = (ConvertTo-SwitchObject @{}) }
        candidate = [PSCustomObject]@{ name = 'candidate'; label = 'p1-batch'; victory = 'C:\builds\p1\victory.exe'; ref = 'p1-batch'; switches = (ConvertTo-SwitchObject @{ VICTORY_KEEP_WORLD_PIPELINES = '1' }) }
    }
    # The upstream batch's headline shape: +12% median fps, -41% longest spike.
    $baselineRuns = @(
        (New-TestRun 'baseline' 1 @((New-TestSpot 'spawn_idle' 60.0 20.0 30.0 100.0))),
        (New-TestRun 'baseline' 2 @((New-TestSpot 'spawn_idle' 62.0 22.0 32.0 120.0))),
        (New-TestRun 'baseline' 3 @((New-TestSpot 'spawn_idle' 58.0 18.0 28.0 110.0)))
    )
    $candidateRuns = @(
        (New-TestRun 'candidate' 1 @((New-TestSpot 'spawn_idle' 67.2 16.0 24.0 70.8))),
        (New-TestRun 'candidate' 2 @((New-TestSpot 'spawn_idle' 67.2 16.0 24.0 70.8))),
        (New-TestRun 'candidate' 3 @((New-TestSpot 'spawn_idle' 67.2 16.0 24.0 70.8)))
    )
    $testRuns = @($baselineRuns + $candidateRuns + (New-TestRun 'baseline' 4 @((New-TestSpot 'spawn_idle' 1000.0 1.0 1.0 1.0)) -Usable $false))
    $testWarnings = Get-BatchWarnings -Runs $testRuns -PlannedRuns 3
    $testCard = New-BatchScorecard -Tag 'selftest' -Settings $testSettings -Arms $testArms -Machine $null -Runs $testRuns -NoisePct 0.5 -Warnings $testWarnings

    Add-SelfCheck $checks 'the arm aggregation is the median/mean/max geometry, unusable runs excluded' {
        $base = $testCard.composition.baseline
        ($base.median_fps -eq 60.0) -and ($base.avg_fps -eq 60.0) -and
        ($base.p95_ms -eq 20.0) -and ($base.p99_ms -eq 30.0) -and
        ($base.longest_spike_ms -eq 120.0) -and ($base.fps_samples -eq 3)
    }
    Add-SelfCheck $checks 'the upstream batch shape reproduces: +12% median, -41% longest spike' {
        $delta = $testCard.composition.delta
        ($delta.median_fps.pct -eq 12.0) -and ($delta.median_fps.verdict -eq 'improved') -and
        ($delta.longest_spike_ms.pct -eq -41.0) -and ($delta.longest_spike_ms.verdict -eq 'improved')
    }
    Add-SelfCheck $checks 'a delta under the noise floor is not separable' {
        $d = Get-MetricDelta 100.0 100.2 $false 0.5
        ($d.verdict -eq 'within noise') -and (Get-MetricDelta 100.0 99.8 $true 0.5).verdict -eq 'within noise'
    }
    Add-SelfCheck $checks 'fps and ms have opposite sign conventions' {
        ((Get-MetricDelta 100.0 112.0 $false 0.5).pct -eq 12.0) -and
        ((Get-MetricDelta 112.0 100.0 $false 0.5).verdict -eq 'regressed') -and
        ((Get-MetricDelta 100.0 59.0 $true 0.5).verdict -eq 'improved')
    }
    Add-SelfCheck $checks 'the composition pools spot-runs (two spots of one run)' {
        $run = New-TestRun 'baseline' 1 @(
            (New-TestSpot 'a' 60.0 20.0 30.0 100.0),
            (New-TestSpot 'b' 40.0 40.0 60.0 200.0))
        $arm = Measure-Arm @($run)
        ($arm.Composition.median_fps -eq 50.0) -and
        ($arm.Composition.avg_fps -eq 50.0) -and
        ($arm.Composition.p95_ms -eq 30.0) -and
        ($arm.Composition.longest_spike_ms -eq 200.0) -and
        ($arm.SpotOrder.Count -eq 2) -and ($arm.Spots['a'].median_fps -eq 60.0) -and
        ($arm.Spots['b'].median_fps -eq 40.0)
    }
    Add-SelfCheck $checks 'a spot missing from one arm still gets a row with no delta' {
        $baseOnly = New-TestRun 'baseline' 1 @((New-TestSpot 'only_here' 60.0 20.0 30.0 100.0))
        $cand = New-TestRun 'candidate' 1 @((New-TestSpot 'other' 70.0 15.0 20.0 80.0))
        $card = New-BatchScorecard -Tag 'selftest' -Settings $testSettings -Arms $testArms -Machine $null -Runs @($baseOnly, $cand) -NoisePct 0.5 -Warnings @()
        ($card.spots.Count -eq 2) -and ($null -eq $card.spots[0].candidate) -and ($null -eq $card.spots[0].delta) -and
        ($card.spots[1].spot -eq 'other')
    }
    Add-SelfCheck $checks 'a pipeline-building run is left out with a reason' {
        # Inside the measured spot window: a pipeline compile wait in a frame.
        $warmLog = 'BENCH_SPOT_START spot=cruise' + "`n" +
            'stutter: frame=214.0ms | pipe_making=12' + "`n" +
            'BENCH_SPOT_END spot=cruise avg_fps=45.0 p95_ms=30.0 p99_ms=50.0 max_ms=220.0' + "`n"
        $health = Get-RunHealth $warmLog
        $measurable = Test-RunMeasurable $health 5
        (-not $measurable.Ok) -and ($measurable.Reason -match 'pipe_making=12')
    }
    Add-SelfCheck $checks 'a clean run is measurable' {
        (Test-RunMeasurable (Get-RunHealth $log) 5).Ok
    }
    Add-SelfCheck $checks 'the published scorecard round-trips through JSON for -ParseOnly' {
        $json = $testCard | ConvertTo-Json -Depth 10
        $back = $json | ConvertFrom-Json
        $runsBack = @($back.runs | ForEach-Object { ConvertFrom-PublishedRun $_ })
        $card = New-BatchScorecard -Tag 'selftest' -Settings $back.settings -Arms $back.arms -Machine $back.machine -Runs $runsBack -NoisePct 0.5 -Warnings @()
        ($card.composition.baseline.median_fps -eq 60.0) -and
        ($card.composition.candidate.p99_ms -eq 24.0) -and
        ($card.composition.delta.longest_spike_ms.pct -eq -41.0) -and
        ($card.runs.Count -eq 7)
    }
    Add-SelfCheck $checks 'the published markdown carries the standard vocabulary and deltas' {
        $markdown = Format-ScorecardMarkdown $testCard
        ($markdown -match '\| median fps \|') -and
        ($markdown -match '\+12\.00%') -and
        ($markdown -match '-41\.00%') -and
        ($markdown -match 'longest spike ms')
    }
    Add-SelfCheck $checks 'the -DryRun command text names both binaries and the switch set' {
        $text = Get-BenchCommandText -TitleExe 'C:\game\title.exe' -VictoryPath 'C:\builds\p1\victory.exe' -BuildProfile 'diag' -ConfigPath '' -GpuName '' -Switches @{ VICTORY_KEEP_WORLD_PIPELINES = '1' } -LogPath 'C:\runs\batch-x\logs\play-batch-run1-candidate.log'
        ($text -match "-Victory 'C:\\builds\\p1\\victory.exe'") -and
        ($text -match "-Exe 'C:\\game\\title.exe'") -and
        ($text -match 'VICTORY_KEEP_WORLD_PIPELINES') -and
        ($text -match 'VICTORY_LOG_FILE')
    }
    Add-SelfCheck $checks 'a candidate log without the treatment line is unusable' {
        (Test-TreatmentApplied 'INFO BENCH_SPOT_END spot=a avg_fps=1' 'hot-page locking on') -ne ''
    }
    Add-SelfCheck $checks 'a candidate log with the treatment line passes' {
        (Test-TreatmentApplied 'INFO hot-page locking on (VICTORY_LOCK_HOT)' 'hot-page locking on') -eq ''
    }
    Add-SelfCheck $checks 'a non-invariant locale still reads log decimals' {
        $old = [System.Threading.Thread]::CurrentThread.CurrentCulture
        try {
            [System.Threading.Thread]::CurrentThread.CurrentCulture = [System.Globalization.CultureInfo]::GetCultureInfo('ru-RU')
            $spot = @((Read-BenchLog 'BENCH_SPOT_END spot=x avg_fps=60.50 p95_ms=20.25 p99_ms=30.75 max_ms=120.5').Spots)[0]
            ($spot.AvgFps -eq 60.5) -and ($spot.P95Ms -eq 20.25) -and ($spot.MaxMs -eq 120.5)
        } finally {
            [System.Threading.Thread]::CurrentThread.CurrentCulture = $old
        }
    }

    $failed = 0
    foreach ($check in $checks) {
        if ($check.Ok) {
            Write-Host "PASS $($check.Name)" -ForegroundColor Green
        } else {
            $failed++
            $detail = ''
            if ($check.Error) { $detail = " ($($check.Error))" }
            Write-Host "FAIL $($check.Name)$detail" -ForegroundColor Red
        }
    }
    Write-Host "SelfTest: $($checks.Count) checks, $failed failed"
    return $failed
}

# ------------------------------------------------------------------ modes ---

if ($SelfTest) {
    exit (Invoke-SelfTest)
}

$repo = Split-Path $PSScriptRoot -Parent
$benchPath = Join-Path $PSScriptRoot 'bench.ps1'

if ($ParseOnly -and -not $Tag) {
    throw '-ParseOnly needs -Tag <tag> of an earlier runs\batch-<tag> (its scorecard.json is the input).'
}
if (-not $Tag) { $Tag = Get-Date -Format 'yyyyMMdd-HHmmss' }
$outDir = Join-Path (Join-Path $repo 'runs') ('batch-' + $Tag)
$logDir = if ($LogDir) { $LogDir } else { Join-Path $outDir 'logs' }

# The two arms: resolved binaries (default: this checkout's target\<Build>\),
# labels, provenance refs and switch sets. A ref is recorded, never checked
# out: build it first with cargo, the command is in the header and README.
$baselinePath = if ($Baseline) { $Baseline } else { Join-Path $repo "target\$Build\victory.exe" }
$candidatePath = if ($Candidate) { $Candidate } else { $baselinePath }
$resolvedBaselineLabel = $BaselineLabel
if (-not $resolvedBaselineLabel) { $resolvedBaselineLabel = [System.IO.Path]::GetFileName($baselinePath) }
$resolvedCandidateLabel = $CandidateLabel
if (-not $resolvedCandidateLabel) { $resolvedCandidateLabel = [System.IO.Path]::GetFileName($candidatePath) }
$headRef = ''
try {
    $head = (& git -C $repo rev-parse --short HEAD 2>$null | Select-Object -First 1)
    if ($head) { $headRef = ([string]$head).Trim() }
} catch {
    $headRef = ''
}
$resolvedBaselineRef = $BaselineRef
if (-not $resolvedBaselineRef) { $resolvedBaselineRef = $headRef }
$resolvedCandidateRef = $CandidateRef
if (-not $resolvedCandidateRef) { $resolvedCandidateRef = $headRef }
$arms = [PSCustomObject]@{
    baseline = [PSCustomObject]@{
        name = 'baseline'
        label = $resolvedBaselineLabel
        victory = $baselinePath
        ref = $resolvedBaselineRef
        switches = ConvertTo-SwitchObject $BaselineMore
    }
    candidate = [PSCustomObject]@{
        name = 'candidate'
        label = $resolvedCandidateLabel
        victory = $candidatePath
        ref = $resolvedCandidateRef
        switches = ConvertTo-SwitchObject $CandidateMore
    }
}
$settings = [PSCustomObject]@{
    exe = $Exe
    build = $Build
    config = $Config
    gpu = $Gpu
    quick = [bool]$Quick
    require_candidate_line = $RequireCandidateLine
    runs = $Runs
    warm_runs = $WarmRuns
    max_fresh_pipelines = $MaxFreshPipelines
    noise_pct = $NoisePct
    out_dir = $outDir
    log_dir = $logDir
}

if ($DryRun) {
    Write-Host 'Dry run: no title is launched, no victory.exe runs, nothing is written.' -ForegroundColor Cyan
    Write-Host "Artifact: $(Join-Path $outDir 'scorecard.json')"
    Write-Host "          $(Join-Path $outDir 'scorecard.md')"
    Write-Host "Runs: $WarmRuns warm-up + $Runs measured per arm, order alternating (baseline first, candidate first, ...)."
    Write-Host ''
    for ($warm = 1; $warm -le $WarmRuns; $warm++) {
        foreach ($armName in @('baseline', 'candidate')) {
            $arm = Get-SummaryValue $arms $armName
            $more = @{}
            if ($null -ne $arm.switches) {
                foreach ($property in $arm.switches.PSObject.Properties) { $more[$property.Name] = $property.Value }
            }
            $logFile = Join-Path $logDir ("play-batch-warm$warm-$armName.log")
            $text = Get-BenchCommandText -TitleExe $Exe -VictoryPath (Get-SummaryValue $arm 'victory') -BuildProfile $Build -ConfigPath $Config -GpuName $Gpu -Switches $more -LogPath $logFile
            Write-Host "warm-up $warm/$WarmRuns ${armName}:"
            Write-Host "  $text"
        }
    }
    for ($index = 1; $index -le $Runs; $index++) {
        $order = if (($index % 2) -eq 1) { @('baseline', 'candidate') } else { @('candidate', 'baseline') }
        foreach ($armName in $order) {
            $arm = Get-SummaryValue $arms $armName
            $more = @{}
            if ($null -ne $arm.switches) {
                foreach ($property in $arm.switches.PSObject.Properties) { $more[$property.Name] = $property.Value }
            }
            $logFile = Join-Path $logDir ("play-batch-run$index-$armName.log")
            $text = Get-BenchCommandText -TitleExe $Exe -VictoryPath (Get-SummaryValue $arm 'victory') -BuildProfile $Build -ConfigPath $Config -GpuName $Gpu -Switches $more -LogPath $logFile
            Write-Host "measured $index/$Runs ${armName}:"
            Write-Host "  $text"
        }
    }
    Write-Host ''
    Write-Host 'After each run the log is parsed with: scripts\bench.ps1 -LogPath <log> -Report (writes the per-run .scorecard.json).'
    exit 0
}

if ($ParseOnly) {
    $artifactPath = Join-Path $outDir 'scorecard.json'
    if (-not (Test-Path -LiteralPath $artifactPath)) {
        throw "No published scorecard at $artifactPath (-Tag must name an earlier batch run)."
    }
    $old = Get-Content -Raw -LiteralPath $artifactPath | ConvertFrom-Json
    $schema = [string](Get-SummaryValue $old 'schema')
    if ($schema -notlike 'revictory.batch.scorecard/*') {
        throw "$artifactPath is not a revictory.batch.scorecard/1 artifact (schema: '$schema')."
    }
    $measuredRuns = [System.Collections.Generic.List[object]]::new()
    foreach ($row in @($old.runs)) { $measuredRuns.Add((ConvertFrom-PublishedRun $row)) }
    $noisePct = 0.5
    $oldNoise = Get-SummaryValue $old.settings 'noise_pct'
    if ($null -ne $oldNoise) { $noisePct = [double]$oldNoise }
    $plannedRuns = 0
    $oldRuns = Get-SummaryValue $old.settings 'runs'
    if ($null -ne $oldRuns) { $plannedRuns = [int]$oldRuns }
    $warnings = Get-BatchWarnings -Runs $measuredRuns.ToArray() -PlannedRuns $plannedRuns
    $card = New-BatchScorecard -Tag $Tag -Settings $old.settings -Arms $old.arms -Machine $old.machine -Runs $measuredRuns.ToArray() -NoisePct $noisePct -Warnings $warnings
    $paths = Publish-BatchScorecard -Scorecard $card -OutDir $outDir
    Write-ScorecardSummary -Scorecard $card -Paths $paths
    if ((Get-ScorecardSampleCount $card) -eq 0) {
        Write-Host 'No usable run in the published scorecard: see the warnings above.' -ForegroundColor Red
        exit 1
    }
    exit 0
}

if (-not $Exe) {
    throw '-Exe <path to the title executable> is required (or pass -SelfTest, -DryRun or -ParseOnly).'
}

# ------------------------------------------------------------------- the run --

$commonMore = @{}
if ($CacheDir) { $commonMore['VICTORY_CACHE_DIR'] = $CacheDir }
if ($DataDir) { $commonMore['VICTORY_DATA_DIR'] = $DataDir }
$context = [PSCustomObject]@{
    Exe = $Exe
    Build = $Build
    Config = $Config
    Gpu = $Gpu
    RequireCandidateLine = $RequireCandidateLine
    Bench = $benchPath
    OutDir = $outDir
    LogDir = $logDir
    CommonMore = $commonMore
    MaxFreshPipelines = $MaxFreshPipelines
}
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
New-Item -ItemType Directory -Force -Path $logDir | Out-Null

$measuredRuns = [System.Collections.Generic.List[object]]::new()
for ($warm = 1; $warm -le $WarmRuns; $warm++) {
    foreach ($armName in @('baseline', 'candidate')) {
        $arm = Get-SummaryValue $arms $armName
        Write-Host "Warm-up $warm/$WarmRuns, $armName ($(Get-SummaryValue $arm 'label'))" -ForegroundColor Cyan
        $warmRecord = Invoke-BatchRun -Context $context -Arm $arm -Name ("warm$warm-$armName") -Index $warm -Measured $false
        Write-Host "  fresh host pipelines: $($warmRecord.Health.Fresh) | pipe_making: $($warmRecord.Health.PipeMaking), spots: $(@($warmRecord.Spots).Count)"
    }
}
for ($index = 1; $index -le $Runs; $index++) {
    $order = if (($index % 2) -eq 1) { @('baseline', 'candidate') } else { @('candidate', 'baseline') }
    foreach ($armName in $order) {
        $arm = Get-SummaryValue $arms $armName
        Write-Host "Measured run $index/$Runs, $armName" -ForegroundColor Cyan
        $run = Invoke-BatchRun -Context $context -Arm $arm -Name ("run$index-$armName") -Index $index -Measured $true
        if ($run.Usable) {
            Write-Host "  usable: $(@($run.Spots).Count) spot(s)" -ForegroundColor Green
        } else {
            Write-Host "  left out: $($run.Why)" -ForegroundColor Yellow
        }
        $measuredRuns.Add($run)
    }
}

$machine = $null
foreach ($run in $measuredRuns) {
    if ($null -ne $run.Machine) { $machine = $run.Machine; break }
}
$warnings = Get-BatchWarnings -Runs $measuredRuns.ToArray() -PlannedRuns $Runs
$card = New-BatchScorecard -Tag $Tag -Settings $settings -Arms $arms -Machine $machine -Runs $measuredRuns.ToArray() -NoisePct $NoisePct -Warnings $warnings
$paths = Publish-BatchScorecard -Scorecard $card -OutDir $outDir
Write-ScorecardSummary -Scorecard $card -Paths $paths
Write-Host ''
Write-Host "Per-run console/scorecards and logs: $outDir" -ForegroundColor Green
if ((Get-ScorecardSampleCount $card) -eq 0) {
    Write-Host 'No usable run: the published scorecard has no measured sample (see the warnings above).' -ForegroundColor Red
    exit 1
}
exit 0
