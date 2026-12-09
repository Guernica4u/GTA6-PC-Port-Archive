<#
.SYNOPSIS
    One-click auto-tune: micro-benchmarks combinations of the existing
    performance switches, picks the fastest combination that ran cleanly, and
    writes `autotune.json` with the recommended environment next to the runs.

.DESCRIPTION
    Runs a bounded matrix of the settings people tune by hand, one route run per
    combination through scripts\bench.ps1 (so the title, the route, the intro
    skip and the per-spot scorecard are the bench's own):

      * FSR preset         VICTORY_FSR_4K        (off/native/.../ultra-performance, 0 = off)
      * frame cap          VICTORY_FRAME_INTERVAL_MS (0 = uncapped, 16.667 = 60 fps, ...)
      * streaming budget   VICTORY_TEXTURE_BUDGET_MB (host texture-copy budget, unset = automatic)
      * anti-lag           VICTORY_ANTILAG2      (0 off, 1 AMD Radeon Anti-Lag 2)

    Each run is measured by scripts\bench.ps1 -Report: the scorecard JSON it writes
    (bench.ps1's `.scorecard.json`) gives the per-spot average fps and frame-time
    p95, and the run's log gives the honesty signals - `BENCH_COMPLETE`, no
    `BENCH_ERROR`, and `BENCH_ROUTE_STATUS` when the build logs one must say `ok`.
    A combination counts as stable only when all of its runs are clean.

    The fastest stable combination is printed in a table, its environment is
    printed ready to paste, and everything is written to `runs\autotune\autotune.json`
    (next to the run logs and scorecards) so a launcher override or a later
    `bench.ps1 -More @{...}` can reuse it.

    Use `-DryRun` to print the matrix and the exact bench.ps1 commands without
    touching the game. Use `-SelfTest` to check the parsing/selection rules
    against synthetic scorecards and logs (no game, no exe, no files written).

.EXAMPLE
    # See the matrix and commands this machine would run:
    scripts\autotune.ps1 -Exe D:\Games\GTAVI\Game\game_scarlett_master.exe -DryRun

.EXAMPLE
    # The default bounded matrix (24 runs) on the bench's own default route:
    scripts\autotune.ps1 -Exe D:\Games\GTAVI\Game\game_scarlett_master.exe

.EXAMPLE
    # Two FSR presets against two frame caps, two runs each, with a named route:
    scripts\autotune.ps1 -Exe D:\Games\GTAVI\Game\game_scarlett_master.exe `
        -Config C:\Users\me\AppData\Local\ReVIctory\bench\myroute.toml `
        -FsrPreset off,quality -FrameCapMs 0,33.333 -TextureBudgetMB '' -AntiLag2 0 `
        -Runs 2 -MaxRuns 16

.EXAMPLE
    # No game: exercise the scorecard parser and the selection rules:
    scripts\autotune.ps1 -SelfTest
#>
param(
    [string]$Exe,
    [string]$Config,
    [string]$Gpu,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [string[]]$FsrPreset = @('off', 'quality', 'performance'),
    [string[]]$FrameCapMs = @('0', '33.333'),
    [string[]]$TextureBudgetMB = @('', '4096'),
    [string[]]$AntiLag2 = @('0', '1'),
    [int]$Runs = 1,
    [int]$MaxRuns = 24,
    [switch]$SkipWarm,
    [switch]$DryRun,
    [switch]$SelfTest,
    [string]$CacheDir,
    [string]$DataDir,
    [string]$Tag = 'autotune'
)
$ErrorActionPreference = 'Stop'

# The switch names the rest of the tree uses, kept here so the matrix spells
# them once: `victory_hle::frame_rate::asked` / `crate::frame` read
# VICTORY_FRAME_INTERVAL_MS, apps\victory\src\fsr_4k.rs reads VICTORY_FSR_4K
# (`0` = off), victory-gpu's resource.rs reads VICTORY_TEXTURE_BUDGET_MB, and
# victory-gpu's live.rs reads VICTORY_ANTILAG2.
$SwitchOrder = @('VICTORY_FSR_4K', 'VICTORY_FSR_VERSION', 'VICTORY_FRAME_INTERVAL_MS', 'VICTORY_TEXTURE_BUDGET_MB', 'VICTORY_ANTILAG2')

# ---------------------------------------------------------------------------
# Pure helpers: matrix, scorecard/log parsing, selection, command formatting.
# -SelfTest checks these without a game or a benchmark run.
# ---------------------------------------------------------------------------

# A PowerShell single-quoted string: values are ours, the quoting is exact.
function Quote-PS([string]$value) {
    return "'" + ($value -replace "'", "''") + "'"
}

# The environment of a combination as ordered key/value pairs, fixed order so
# the printed command is always the same for the same combination.
function Get-EnvPairs($EnvMap) {
    $pairs = [System.Collections.Generic.List[object]]::new()
    foreach ($key in $SwitchOrder) {
        if ($EnvMap.Contains($key)) {
            $pairs.Add([PSCustomObject]@{ Key = $key; Value = [string]$EnvMap[$key] })
        }
    }
    foreach ($key in $EnvMap.Keys) {
        if ($SwitchOrder -notcontains $key) {
            $pairs.Add([PSCustomObject]@{ Key = [string]$key; Value = [string]$EnvMap[$key] })
        }
    }
    return $pairs.ToArray()
}

# `$env:VICTORY_FSR_4K='quality'; $env:VICTORY_FRAME_INTERVAL_MS='0'; ...`
function Get-EnvCommand($EnvMap) {
    $parts = foreach ($pair in @(Get-EnvPairs $EnvMap)) {
        '$env:{0}={1}' -f $pair.Key, (Quote-PS $pair.Value)
    }
    return ($parts -join '; ')
}

# `@{ VICTORY_FSR_4K = 'quality'; VICTORY_FRAME_INTERVAL_MS = '0' }` for `-More`.
function Get-BenchMore($EnvMap) {
    $parts = foreach ($pair in @(Get-EnvPairs $EnvMap)) {
        '{0} = {1}' -f $pair.Key, (Quote-PS $pair.Value)
    }
    return '@{ ' + ($parts -join '; ') + ' }'
}

# One point of the matrix: the chosen values, the environment they become, and
# a file-safe name. An empty texture budget means the switch is left unset
# (the automatic budget), not an empty value; `off` FSR is `VICTORY_FSR_4K=0`
# (the value apps\victory\src\fsr_4k.rs reads as "no PC upscaler").
function New-AutotuneCombo([int]$Index, [string]$Fsr, [string]$CapMs, [string]$TextureMB, [string]$AntiLag) {
    $fsrEnv = if ($Fsr -eq 'off') { '0' } else { $Fsr }
    $envMap = [ordered]@{
        VICTORY_FSR_4K            = $fsrEnv
        VICTORY_FSR_VERSION       = '4'
        VICTORY_FRAME_INTERVAL_MS = $CapMs
        VICTORY_ANTILAG2          = $AntiLag
    }
    if (-not [string]::IsNullOrEmpty($TextureMB)) {
        $envMap['VICTORY_TEXTURE_BUDGET_MB'] = $TextureMB
    }
    $safeCap = $CapMs -replace '\.', '_'
    $safeTex = if ([string]::IsNullOrEmpty($TextureMB)) { 'auto' } else { $TextureMB }
    [PSCustomObject]@{
        Index          = $Index
        Fsr            = $Fsr
        FrameCapMs     = $CapMs
        TextureBudgetMB = $TextureMB
        AntiLag2       = $AntiLag
        Env            = $envMap
        Name           = ('c{0:d2}-fsr-{1}-cap-{2}-tex-{3}-al-{4}' -f $Index, $Fsr, $safeCap, $safeTex, $AntiLag)
    }
}

# Every combination of the four knobs, in a fixed order. The product is bounded
# by -MaxRuns before anything runs (see the main body).
function New-AutotuneMatrix {
    param(
        [string[]]$Fsr,
        [string[]]$Cap,
        [string[]]$Texture,
        [string[]]$AntiLag
    )
    $rows = [System.Collections.Generic.List[object]]::new()
    $index = 0
    # The loop variables are deliberately not named after the array parameters:
    # PowerShell variable names are case-insensitive, so `$texture in $Texture`
    # would overwrite the collection it is enumerating.
    foreach ($fsrValue in $Fsr) {
        foreach ($capValue in $Cap) {
            foreach ($textureValue in $Texture) {
                foreach ($antiLagValue in $AntiLag) {
                    $index++
                    $rows.Add((New-AutotuneCombo -Index $index -Fsr $fsrValue -CapMs $capValue -TextureMB $textureValue -AntiLag $antiLagValue))
                }
            }
        }
    }
    return $rows.ToArray()
}

# The parts of bench.ps1's scorecard that the tuner scores. `avg_fps` is what
# bench.ps1 writes; `fps.avg` is the fallback for older scorecards.
function ConvertFrom-ScorecardText([string]$Text) {
    if ([string]::IsNullOrWhiteSpace($Text)) { return $null }
    try {
        $json = $Text | ConvertFrom-Json
    } catch {
        return $null
    }
    $spots = [System.Collections.Generic.List[object]]::new()
    foreach ($spot in @($json.spots)) {
        if ($null -eq $spot) { continue }
        $fps = $null
        if ($null -ne $spot.avg_fps) {
            $fps = [double]$spot.avg_fps
        } elseif ($null -ne $spot.fps -and $null -ne $spot.fps.avg) {
            $fps = [double]$spot.fps.avg
        }
        $p95 = $null
        if ($null -ne $spot.frame_ms -and $null -ne $spot.frame_ms.p95) {
            $p95 = [double]$spot.frame_ms.p95
        }
        $spots.Add([PSCustomObject]@{
            Spot  = if ($null -ne $spot.spot) { [string]$spot.spot } else { '' }
            Fps   = $fps
            P95Ms = $p95
        })
    }
    [PSCustomObject]@{
        Generated = if ($null -ne $json.generated) { [string]$json.generated } else { $null }
        Log       = if ($null -ne $json.log) { [string]$json.log } else { $null }
        Gpu       = if ($null -ne $json.gpu) { [string]$json.gpu } else { $null }
        Spots     = $spots.ToArray()
    }
}

# ---------------------------------------------------------------------------
# Scorecard JSON is the bench's own machine-readable output. The F1 page in
# victory-gpu parses the same file with its own small parser.
function Read-ScorecardFile([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    return ConvertFrom-ScorecardText (Get-Content -Raw -LiteralPath $Path)
}

# The mean of the per-spot average fps of a scorecard, unrounded.
function Get-ScoreMeanFps($Score) {
    if ($null -eq $Score) { return $null }
    $values = @(@($Score.Spots) | Where-Object { $null -ne $_.Fps } | ForEach-Object { [double]$_.Fps })
    if ($values.Count -eq 0) { return $null }
    return ($values | Measure-Object -Average).Average
}

# The mean of the per-spot frame-time p95 (ms) of a scorecard, unrounded.
function Get-ScoreMeanP95($Score) {
    if ($null -eq $Score) { return $null }
    $values = @(@($Score.Spots) | Where-Object { $null -ne $_.P95Ms } | ForEach-Object { [double]$_.P95Ms })
    if ($values.Count -eq 0) { return $null }
    return ($values | Measure-Object -Average).Average
}

# Whether a run finished honestly. A run is stable only when the log says the
# route completed, no BENCH_ERROR was logged, the route status (when the build
# logs one) is `ok`, and a scorecard with spots came out of it.
function Get-RunVerdict([string]$LogText, $Score) {
    $reasons = [System.Collections.Generic.List[string]]::new()
    if ([string]::IsNullOrWhiteSpace($LogText)) {
        $reasons.Add('no log: the run did not start')
    } else {
        if ($LogText -notmatch 'BENCH_COMPLETE') {
            $reasons.Add('no BENCH_COMPLETE in the log: the route did not finish')
        }
        if ($LogText -match 'BENCH_ERROR') {
            $reasons.Add('BENCH_ERROR in the log')
        }
        $status = $null
        foreach ($match in [regex]::Matches($LogText, 'BENCH_ROUTE_STATUS[^\r\n]*status=([A-Za-z_]+)')) {
            $status = $match.Groups[1].Value
        }
        if ($null -ne $status -and $status -ne 'ok') {
            $reasons.Add("route status $status")
        }
    }
    if ($null -eq $Score) {
        $reasons.Add('no scorecard')
    } elseif (@($Score.Spots).Count -eq 0) {
        $reasons.Add('scorecard has no spots')
    }
    [PSCustomObject]@{
        Stable = ($reasons.Count -eq 0)
        Reason = ($reasons -join '; ')
    }
}

# The fastest combination whose every run was stable. Ties on the mean fps go
# to the lower frame-time p95, then to the lower index, so the pick never
# depends on the order the rows happen to be in.
function Select-BestStable([object[]]$Rows) {
    $best = $null
    foreach ($row in @($Rows)) {
        if (-not $row.Stable) { continue }
        if ($null -eq $row.MeanFps) { continue }
        if ($null -eq $best) {
            $best = $row
            continue
        }
        $better = $false
        if ($row.MeanFps -gt $best.MeanFps) {
            $better = $true
        } elseif ($row.MeanFps -eq $best.MeanFps) {
            $rowP95 = if ($null -ne $row.MeanP95) { $row.MeanP95 } else { [double]::MaxValue }
            $bestP95 = if ($null -ne $best.MeanP95) { $best.MeanP95 } else { [double]::MaxValue }
            if ($rowP95 -lt $bestP95) {
                $better = $true
            } elseif ($rowP95 -eq $bestP95 -and $row.Index -lt $best.Index) {
                $better = $true
            }
        }
        if ($better) { $best = $row }
    }
    return $best
}

# The command a user runs to repeat the winning combination outside the page:
# the repo's own bench script with the environment passed through -More.
function Get-RecommendedCommand([string]$BenchPath, [string]$ExePath, $EnvMap) {
    $exe = if ([string]::IsNullOrEmpty($ExePath)) { '<path to game_scarlett_master.exe>' } else { $ExePath }
    return ('& {0} -Exe {1} -More {2} -Report' -f (Quote-PS $BenchPath), (Quote-PS $exe), (Get-BenchMore $EnvMap))
}

# The `autotune.json` document: every combination with its runs, and the pick.
function ConvertTo-AutotuneJson($Result) {
    $combinations = foreach ($row in @($Result.Rows)) {
        [PSCustomObject]@{
            index             = $row.Index
            fsr               = $row.Fsr
            frame_cap_ms      = $row.FrameCapMs
            texture_budget_mb = if ([string]::IsNullOrEmpty($row.TextureBudgetMB)) { $null } else { $row.TextureBudgetMB }
            antilag2          = $row.AntiLag2
            stable            = [bool]$row.Stable
            reason            = $row.Reason
            mean_fps          = $row.MeanFps
            mean_p95_ms       = $row.MeanP95
            runs              = @($row.Runs)
        }
    }
    $best = $null
    if ($null -ne $Result.Best) {
        $best = [PSCustomObject]@{
            index             = $Result.Best.Index
            fsr               = $Result.Best.Fsr
            frame_cap_ms      = $Result.Best.FrameCapMs
            texture_budget_mb = if ([string]::IsNullOrEmpty($Result.Best.TextureBudgetMB)) { $null } else { $Result.Best.TextureBudgetMB }
            antilag2          = $Result.Best.AntiLag2
            mean_fps          = $Result.Best.MeanFps
            mean_p95_ms       = $Result.Best.MeanP95
            env               = [PSCustomObject]$Result.Best.Env
            command           = $Result.BestCommand
        }
    }
    [PSCustomObject]@{
        generated       = (Get-Date).ToString('o')
        exe             = $Result.Exe
        route           = $Result.Route
        build           = $Result.Build
        gpu             = $Result.Gpu
        runs_per_combo  = $Result.Runs
        max_runs        = $Result.MaxRuns
        combinations    = @($combinations)
        recommended     = $best
    }
}

# ---------------------------------------------------------------------------
# -SelfTest: the rules above, on synthetic scorecards and logs (no game).
# ---------------------------------------------------------------------------

function Invoke-SelfTest {
    $checks = [System.Collections.Generic.List[object]]::new()
    function Add-Check([string]$Name, [scriptblock]$Body) {
        try {
            $ok = [bool](& $Body)
            $checks.Add([PSCustomObject]@{ Name = $Name; Ok = $ok; Error = $null })
        } catch {
            $checks.Add([PSCustomObject]@{ Name = $Name; Ok = $false; Error = $_.Exception.Message })
        }
    }

    $cleanLog = @'
BENCH_SPOT_START spot=cruise
50.0 fps | 20.0ms (prep 1.0ms, gpu 10.0ms, present 0.5ms, idle 1.0ms) | draws=1200
BENCH_SPOT_END spot=cruise elapsed_s=10.00 frames=500 avg_fps=50.00 p95_ms=21.0
BENCH_ROUTE_STATUS status=ok
BENCH_COMPLETE: flushing caches and exiting cleanly
'@
    $failedRouteLog = @'
BENCH_SPOT_END spot=cruise elapsed_s=3.00 frames=100 avg_fps=33.00
BENCH_ROUTE_STATUS status=failed_after_setup
BENCH_COMPLETE: all steps finished
'@
    $errorLog = "BENCH_ERROR: failed to load benchmark config`nBENCH_COMPLETE: all steps finished"
    $unfinishedLog = "BENCH_SPOT_START spot=cruise`n20.0 fps | 50.0ms | draws=3"
    $scoreJson = @'
{
  "generated": "2026-12-09T12:00:00.0000000+03:00",
  "log": "play-20261209-120000.log",
  "gpu": "AMD Radeon RX 9070",
  "spots": [
    { "spot": "idle", "seconds": 10.0, "frames": 500, "avg_fps": 50.0, "fps": { "count": 50, "avg": 49.0 }, "frame_ms": { "p95": 21.0 } },
    { "spot": "cruise", "seconds": 10.0, "frames": 600, "avg_fps": 60.0, "fps": { "count": 60, "avg": 59.0 }, "frame_ms": { "p95": 19.0 } }
  ]
}
'@
    $oldShapeJson = @'
{ "spots": [ { "spot": "idle", "fps": { "count": 3, "avg": 41.0 }, "frame_ms": { "p95": 24.0 } } ] }
'@

    Add-Check 'the default matrix is 24 combinations of the four switches' {
        $matrix = @(New-AutotuneMatrix -Fsr @('off', 'quality', 'performance') -Cap @('0', '33.333') -Texture @('', '4096') -AntiLag @('0', '1'))
        if ($matrix.Count -ne 24) { throw "count=$($matrix.Count)" }
        if ($matrix[0].Name -ne 'c01-fsr-off-cap-0-tex-auto-al-0') { throw "first=$($matrix[0].Name)" }
        if ($matrix[23].Name -ne 'c24-fsr-performance-cap-33_333-tex-4096-al-1') { throw "last=$($matrix[23].Name)" }
        $true
    }
    Add-Check 'a combination sets all four switches, and leaves the texture budget unset when empty' {
        $withBudget = New-AutotuneCombo -Index 1 -Fsr 'quality' -CapMs '0' -TextureMB '4096' -AntiLag '1'
        $without = New-AutotuneCombo -Index 2 -Fsr 'quality' -CapMs '0' -TextureMB '' -AntiLag '0'
        ($withBudget.Env['VICTORY_TEXTURE_BUDGET_MB'] -eq '4096') -and (-not $without.Env.Contains('VICTORY_TEXTURE_BUDGET_MB')) -and
        ($withBudget.Env['VICTORY_FSR_4K'] -eq 'quality') -and ($withBudget.Env['VICTORY_FRAME_INTERVAL_MS'] -eq '0') -and ($withBudget.Env['VICTORY_ANTILAG2'] -eq '1')
    }
    Add-Check 'the env command is exact and in a fixed order' {
        $envMap = New-AutotuneCombo -Index 1 -Fsr 'quality' -CapMs '0' -TextureMB '4096' -AntiLag '1'
        (Get-EnvCommand $envMap.Env) -eq ('$env:VICTORY_FSR_4K=''quality''; $env:VICTORY_FSR_VERSION=''4''; ' +
            '$env:VICTORY_FRAME_INTERVAL_MS=''0''; $env:VICTORY_TEXTURE_BUDGET_MB=''4096''; $env:VICTORY_ANTILAG2=''1''')
    }
    Add-Check 'the -More text is exact' {
        $envMap = New-AutotuneCombo -Index 1 -Fsr 'off' -CapMs '33.333' -TextureMB '' -AntiLag '0'
        (Get-BenchMore $envMap.Env) -eq '@{ VICTORY_FSR_4K = ''0''; VICTORY_FSR_VERSION = ''4''; VICTORY_FRAME_INTERVAL_MS = ''33.333''; VICTORY_ANTILAG2 = ''0'' }'
    }
    Add-Check 'the off FSR preset becomes the VICTORY_FSR_4K=0 the title reads as no upscaler' {
        $off = New-AutotuneCombo -Index 1 -Fsr 'off' -CapMs '0' -TextureMB '' -AntiLag '0'
        $on = New-AutotuneCombo -Index 2 -Fsr 'quality' -CapMs '0' -TextureMB '' -AntiLag '0'
        ($off.Env['VICTORY_FSR_4K'] -eq '0') -and ($on.Env['VICTORY_FSR_4K'] -eq 'quality') -and ($off.Name -match 'fsr-off')
    }
    Add-Check 'a scorecard parses to per-spot fps and p95, averaged unrounded' {
        $score = ConvertFrom-ScorecardText $scoreJson
        ($null -ne $score) -and ($score.Spots.Count -eq 2) -and
        ([math]::Abs((Get-ScoreMeanFps $score) - 55.0) -lt 1e-9) -and
        ([math]::Abs((Get-ScoreMeanP95 $score) - 20.0) -lt 1e-9) -and
        ($score.Gpu -eq 'AMD Radeon RX 9070')
    }
    Add-Check 'an older scorecard without avg_fps still scores through fps.avg' {
        $score = ConvertFrom-ScorecardText $oldShapeJson
        ([math]::Abs((Get-ScoreMeanFps $score) - 41.0) -lt 1e-9) -and ([math]::Abs((Get-ScoreMeanP95 $score) - 24.0) -lt 1e-9)
    }
    Add-Check 'text that is not JSON reads as no scorecard' {
        $null -eq (ConvertFrom-ScorecardText 'BENCH_COMPLETE: not json')
    }
    Add-Check 'a clean run with a scorecard is stable' {
        $verdict = Get-RunVerdict $cleanLog (ConvertFrom-ScorecardText $scoreJson)
        $verdict.Stable -and ($verdict.Reason -eq '')
    }
    Add-Check 'a route that did not finish is not stable' {
        $verdict = Get-RunVerdict $unfinishedLog (ConvertFrom-ScorecardText $scoreJson)
        (-not $verdict.Stable) -and ($verdict.Reason -match 'BENCH_COMPLETE')
    }
    Add-Check 'a not-ok route status is not stable' {
        $verdict = Get-RunVerdict $failedRouteLog (ConvertFrom-ScorecardText $scoreJson)
        (-not $verdict.Stable) -and ($verdict.Reason -match 'failed_after_setup')
    }
    Add-Check 'a BENCH_ERROR is not stable' {
        $verdict = Get-RunVerdict $errorLog (ConvertFrom-ScorecardText $scoreJson)
        (-not $verdict.Stable) -and ($verdict.Reason -match 'BENCH_ERROR')
    }
    Add-Check 'a run with no scorecard is not stable' {
        $verdict = Get-RunVerdict $cleanLog $null
        (-not $verdict.Stable) -and ($verdict.Reason -match 'no scorecard')
    }
    Add-Check 'the selection takes the fastest stable combination' {
        $rows = @(
            [PSCustomObject]@{ Index = 1; Stable = $false; MeanFps = 90.0; MeanP95 = 10.0 },
            [PSCustomObject]@{ Index = 2; Stable = $true; MeanFps = 50.0; MeanP95 = 20.0 },
            [PSCustomObject]@{ Index = 3; Stable = $true; MeanFps = 60.0; MeanP95 = 22.0 }
        )
        (Select-BestStable $rows).Index -eq 3
    }
    Add-Check 'a tie on fps goes to the lower frame-time p95' {
        $rows = @(
            [PSCustomObject]@{ Index = 1; Stable = $true; MeanFps = 60.0; MeanP95 = 22.0 },
            [PSCustomObject]@{ Index = 2; Stable = $true; MeanFps = 60.0; MeanP95 = 18.0 }
        )
        (Select-BestStable $rows).Index -eq 2
    }
    Add-Check 'no stable combination selects nothing' {
        $rows = @(
            [PSCustomObject]@{ Index = 1; Stable = $false; MeanFps = 90.0; MeanP95 = 10.0 },
            [PSCustomObject]@{ Index = 2; Stable = $false; MeanFps = 80.0; MeanP95 = 12.0 }
        )
        $null -eq (Select-BestStable $rows)
    }
    Add-Check 'the exact bench.ps1 command names the route and the environment' {
        $envMap = New-AutotuneCombo -Index 1 -Fsr 'quality' -CapMs '0' -TextureMB '' -AntiLag '1'
        $command = Get-RecommendedCommand '.\scripts\bench.ps1' 'D:\GTAVI\game.exe' $envMap.Env
        $command -eq ('& ''.\scripts\bench.ps1'' -Exe ''D:\GTAVI\game.exe'' -More @{ ' +
            'VICTORY_FSR_4K = ''quality''; VICTORY_FSR_VERSION = ''4''; VICTORY_FRAME_INTERVAL_MS = ''0''; ' +
            'VICTORY_ANTILAG2 = ''1'' } -Report')
    }
    Add-Check 'autotune.json carries every run and the pick' {
        $combo = New-AutotuneCombo -Index 3 -Fsr 'quality' -CapMs '0' -TextureMB '4096' -AntiLag '0'
        $rows = @([PSCustomObject]@{
            Index = 3; Fsr = 'quality'; FrameCapMs = '0'; TextureBudgetMB = '4096'; AntiLag2 = '0'
            Stable = $true; Reason = ''; MeanFps = 61.5; MeanP95 = 18.25; Runs = @('run1.log'); Env = $combo.Env
        })
        $best = $rows[0]
        $doc = ConvertTo-AutotuneJson ([PSCustomObject]@{
            Rows = $rows
            Best = $best
            BestCommand = 'repeat it'
            Exe = 'game.exe'; Route = 'builtin:cruise'; Build = 'diag'; Gpu = $null; Runs = 1; MaxRuns = 24
        })
        ($doc.combinations.Count -eq 1) -and ($doc.recommended.index -eq 3) -and
        ($doc.recommended.mean_fps -eq 61.5) -and ($doc.recommended.env.VICTORY_FSR_4K -eq 'quality')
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

# ---------------------------------------------------------------------------
# The matrix: built here so -DryRun and the bound check see the same list.
# ---------------------------------------------------------------------------

$matrix = @(New-AutotuneMatrix -Fsr $FsrPreset -Cap $FrameCapMs -Texture $TextureBudgetMB -AntiLag $AntiLag2)
$plannedRuns = $matrix.Count * [math]::Max($Runs, 1)
$benchPath = Join-Path $PSScriptRoot 'bench.ps1'

if ($DryRun) {
    Write-Host "Auto-tune matrix: $($matrix.Count) combinations x $([math]::Max($Runs, 1)) run(s) = $plannedRuns benchmark run(s)" -ForegroundColor Cyan
    if ($plannedRuns -gt $MaxRuns) {
        Write-Host "  (over -MaxRuns ${MaxRuns}: raise -MaxRuns or narrow the matrix before running for real)" -ForegroundColor Yellow
    }
    foreach ($combo in $matrix) {
        Write-Host ""
        Write-Host ('[{0:d2}] FSR {1} - frame cap {2} ms - texture budget {3} MB - anti-lag {4}' -f
            $combo.Index, $combo.Fsr, $combo.FrameCapMs,
            $(if ([string]::IsNullOrEmpty($combo.TextureBudgetMB)) { 'auto' } else { $combo.TextureBudgetMB }), $combo.AntiLag2) -ForegroundColor Cyan
        Write-Host ('    {0}' -f (Get-EnvCommand $combo.Env))
        $benchArgs = ('& {0} -Exe {1} -Build {2}' -f (Quote-PS $benchPath), (Quote-PS $Exe), (Quote-PS $Build))
        if (-not [string]::IsNullOrEmpty($Config)) { $benchArgs += (' -Config {0}' -f (Quote-PS $Config)) }
        if (-not [string]::IsNullOrEmpty($Gpu)) { $benchArgs += (' -Gpu {0}' -f (Quote-PS $Gpu)) }
        $benchArgs += (' -More {0}' -f (Get-BenchMore $combo.Env))
        Write-Host ('    {0}' -f $benchArgs)
    }
    Write-Host ""
    Write-Host "Dry run: nothing was launched. Drop -DryRun to benchmark the matrix." -ForegroundColor Green
    exit 0
}

if ([string]::IsNullOrWhiteSpace($Exe)) {
    throw '-Exe <path to game_scarlett_master.exe> is required (or pass -DryRun / -SelfTest).'
}
if (-not (Test-Path -LiteralPath $Exe)) {
    throw "No executable at '$Exe'."
}
if ($plannedRuns -gt $MaxRuns) {
    throw ("The matrix is $($matrix.Count) combinations x $([math]::Max($Runs, 1)) run(s) = $plannedRuns runs, over " +
        "-MaxRuns $MaxRuns. Narrow the matrix (-FsrPreset, -FrameCapMs, -TextureBudgetMB, -AntiLag2) or raise -MaxRuns.")
}

# ---------------------------------------------------------------------------
# The run: each combination through bench.ps1 in a child PowerShell, then the
# bench's own log parse (-LogPath ... -Report) for its scorecard JSON.
# ---------------------------------------------------------------------------

$repo = Split-Path $PSScriptRoot -Parent
$outDir = Join-Path $repo "runs\$Tag"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$hostExe = if ($PSVersionTable.PSEdition -eq 'Core') {
    Join-Path $PSHOME 'pwsh.exe'
} else {
    Join-Path $PSHOME 'powershell.exe'
}

# Settings every run shares: where the title's derived data lives, when asked.
$commonMore = @{}
if (-not [string]::IsNullOrEmpty($CacheDir)) { $commonMore['VICTORY_CACHE_DIR'] = $CacheDir }
if (-not [string]::IsNullOrEmpty($DataDir)) { $commonMore['VICTORY_DATA_DIR'] = $DataDir }

# Runs bench.ps1 in a child PowerShell, so one crashing combination cannot take
# the tuner down with it. Returns the exit code; the console text is in the file.
function Invoke-BenchChild([string]$Command) {
    $wrapped = '{0} *>&1 | Tee-Object -FilePath {1}' -f $Command, (Quote-PS $script:consolePath)
    & $script:hostExe -NoProfile -NonInteractive -Command $wrapped | Out-Null
    return $LASTEXITCODE
}

# One benchmark run of one combination: returns the log text, its scorecard and
# the honesty verdict.
function Invoke-ComboRun($Combo, [string]$Name) {
    $logPath = Join-Path $outDir "$Name.log"
    $scorePath = [System.IO.Path]::ChangeExtension($logPath, '.scorecard.json')
    foreach ($stale in @($logPath, $scorePath)) {
        if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale -Force }
    }
    $more = @{}
    foreach ($key in $commonMore.Keys) { $more[$key] = $commonMore[$key] }
    foreach ($key in $Combo.Env.Keys) { $more[$key] = $Combo.Env[$key] }
    $more['VICTORY_LOG_FILE'] = $logPath

    $benchArgs = ('& {0} -Exe {1} -Build {2}' -f (Quote-PS $benchPath), (Quote-PS $Exe), (Quote-PS $Build))
    if (-not [string]::IsNullOrEmpty($Config)) { $benchArgs += (' -Config {0}' -f (Quote-PS $Config)) }
    if (-not [string]::IsNullOrEmpty($Gpu)) { $benchArgs += (' -Gpu {0}' -f (Quote-PS $Gpu)) }
    $benchArgs += (' -More {0}' -f (Get-BenchMore $more))

    $script:consolePath = Join-Path $outDir "$Name.console.txt"
    $exitCode = Invoke-BenchChild $benchArgs

    $logText = if (Test-Path -LiteralPath $logPath) { Get-Content -Raw -LiteralPath $logPath } else { '' }
    if (-not [string]::IsNullOrWhiteSpace($logText)) {
        # bench.ps1's own parser writes the scorecard next to the log (-Report).
        $parse = '& {0} -LogPath {1} -Report' -f (Quote-PS $benchPath), (Quote-PS $logPath)
        $script:consolePath = Join-Path $outDir "$Name.parse.txt"
        $null = Invoke-BenchChild $parse
    }
    $score = Read-ScorecardFile $scorePath
    $verdict = Get-RunVerdict $logText $score
    if ($exitCode -ne 0 -and $verdict.Stable) {
        $verdict = [PSCustomObject]@{ Stable = $false; Reason = "bench.ps1 exited $exitCode" }
    }
    [PSCustomObject]@{
        Name     = $Name
        LogPath  = if (Test-Path -LiteralPath $logPath) { $logPath } else { $null }
        Score    = $score
        Verdict  = $verdict
    }
}

# Warm-up: the first run of a route compiles its pipelines and tells whether the
# bench can run at all; it is not a measurement and is left out of the table.
if (-not $SkipWarm) {
    Write-Host "Warm-up run (not measured): $($matrix[0].Name)" -ForegroundColor Cyan
    $warm = Invoke-ComboRun $matrix[0] 'warm'
    if (-not $warm.Verdict.Stable -and $null -eq $warm.LogPath) {
        throw ("The warm-up benchmark run wrote no log ($($warm.Verdict.Reason)). Check -Exe, -Build " +
            "and that target\$Build\victory.exe is built.")
    }
    if (-not $warm.Verdict.Stable) {
        Write-Host "  warm-up was not a clean measurement ($($warm.Verdict.Reason)); kept out of the table" -ForegroundColor Yellow
    } else {
        Write-Host "  warm-up clean" -ForegroundColor Green
    }
}

$rows = [System.Collections.Generic.List[object]]::new()
foreach ($combo in $matrix) {
    Write-Host ""
    Write-Host ('[{0:d2}/{1:d2}] FSR {2} - cap {3} ms - texture {4} MB - anti-lag {5}' -f
        $combo.Index, $matrix.Count, $combo.Fsr, $combo.FrameCapMs,
        $(if ([string]::IsNullOrEmpty($combo.TextureBudgetMB)) { 'auto' } else { $combo.TextureBudgetMB }), $combo.AntiLag2) -ForegroundColor Cyan
    $runs = [System.Collections.Generic.List[object]]::new()
    for ($iteration = 1; $iteration -le [math]::Max($Runs, 1); $iteration++) {
        $name = if ([math]::Max($Runs, 1) -eq 1) { $combo.Name } else { '{0}-run{1}' -f $combo.Name, $iteration }
        $run = Invoke-ComboRun $combo $name
        $runs.Add($run)
        if ($run.Verdict.Stable) {
            Write-Host ("  run {0}: {1:N2} fps mean" -f $iteration, (Get-ScoreMeanFps $run.Score)) -ForegroundColor Green
        } else {
            Write-Host ("  run {0}: left out - {1}" -f $iteration, $run.Verdict.Reason) -ForegroundColor Yellow
        }
    }
    $usable = @($runs | Where-Object { $_.Verdict.Stable -and $null -ne (Get-ScoreMeanFps $_.Score) })
    $means = @($usable | ForEach-Object { Get-ScoreMeanFps $_.Score })
    $p95s = @($usable | ForEach-Object { Get-ScoreMeanP95 $_.Score } | Where-Object { $null -ne $_ })
    $reasons = @($runs | Where-Object { -not $_.Verdict.Stable } | ForEach-Object { $_.Verdict.Reason })
    $rows.Add([PSCustomObject]@{
        Index           = $combo.Index
        Fsr             = $combo.Fsr
        FrameCapMs      = $combo.FrameCapMs
        TextureBudgetMB = $combo.TextureBudgetMB
        AntiLag2        = $combo.AntiLag2
        Env             = $combo.Env
        Stable          = ($usable.Count -eq $runs.Count -and $runs.Count -gt 0)
        Reason          = ($reasons -join '; ')
        MeanFps         = if ($means.Count -gt 0) { ($means | Measure-Object -Average).Average } else { $null }
        MeanP95         = if ($p95s.Count -gt 0) { ($p95s | Measure-Object -Average).Average } else { $null }
        Runs            = @($runs | ForEach-Object { $_.Name })
    })
}

# ---------------------------------------------------------------------------
# Table, pick, autotune.json.
# ---------------------------------------------------------------------------

$table = foreach ($row in $rows) {
    [PSCustomObject]@{
        '#'        = $row.Index
        FSR        = $row.Fsr
        'Cap ms'   = $row.FrameCapMs
        'Tex MB'   = if ([string]::IsNullOrEmpty($row.TextureBudgetMB)) { 'auto' } else { $row.TextureBudgetMB }
        AntiLag2   = $row.AntiLag2
        Stable     = if ($row.Stable) { 'yes' } else { 'no' }
        'Mean fps' = if ($null -ne $row.MeanFps) { '{0:N2}' -f $row.MeanFps } else { '-' }
        'p95 ms'   = if ($null -ne $row.MeanP95) { '{0:N1}' -f $row.MeanP95 } else { '-' }
        Why        = $row.Reason
    }
}
Write-Host ""
$table | Format-Table -AutoSize

$best = Select-BestStable $rows
$bestCommand = if ($null -ne $best) {
    Get-RecommendedCommand $benchPath $Exe $best.Env
}

# The recommended environment as the launcher's Launch Overrides tab (or any
# VICTORY_* consumer) takes it, plus the one-line command that repeats the run.
if ($null -ne $best) {
    $bestTexture = if ([string]::IsNullOrEmpty($best.TextureBudgetMB)) { 'auto' } else { $best.TextureBudgetMB }
    $bestLine = "Fastest stable combination: #$($best.Index) - FSR $($best.Fsr), cap $($best.FrameCapMs) ms, " +
        "texture $bestTexture MB, anti-lag $($best.AntiLag2)"
    Write-Host $bestLine -ForegroundColor Green
    Write-Host ('  {0:N2} fps mean, {1:N1} ms frame-time p95' -f $best.MeanFps, $best.MeanP95) -ForegroundColor Green
    Write-Host "  Apply in the launcher: Settings -> Launch Overrides, add:" -ForegroundColor Cyan
    foreach ($pair in @(Get-EnvPairs $best.Env)) {
        Write-Host ('    {0} = {1}' -f $pair.Key, $pair.Value) -ForegroundColor Cyan
    }
    Write-Host "  Or repeat the benchmark exactly:" -ForegroundColor Cyan
    Write-Host ('    {0}' -f $bestCommand) -ForegroundColor Cyan
} else {
    Write-Host "No stable combination: every run left something out (see the table's Why column)." -ForegroundColor Yellow
    Write-Host "Benchmark at least one combination cleanly before tuning around it." -ForegroundColor Yellow
}

$document = ConvertTo-AutotuneJson ([PSCustomObject]@{
    Rows = $rows.ToArray()
    Best = $best
    BestCommand = $bestCommand
    Exe = $Exe
    Route = if ([string]::IsNullOrEmpty($Config)) { 'bench.ps1 default (saved bookmarks, else builtin:cruise)' } else { $Config }
    Build = $Build
    Gpu = $Gpu
    Runs = [math]::Max($Runs, 1)
    MaxRuns = $MaxRuns
})
$jsonPath = Join-Path $outDir 'autotune.json'
$document | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $jsonPath -Encoding utf8
Write-Host ""
Write-Host "Auto-tune result: $jsonPath" -ForegroundColor Green
Write-Host "Logs, scorecards and the per-run console output are next to it." -ForegroundColor Green

if ($null -eq $best) { exit 1 }
exit 0
