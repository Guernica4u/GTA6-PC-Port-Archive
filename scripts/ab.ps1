# Automatic A/B of one route and two settings sets.
#
# Runs scripts\bench.ps1 (which launches the title and measures the route),
# first a few warm-up runs until the pipeline library stops compiling fresh
# pipelines, then the measured runs of A and B in alternating order, and
# prints the per-spot averages and their difference.
#
#   scripts\ab.ps1 -Exe D:\Games\GTAVI\Game\game_scarlett_master.exe -Gpu 9070 `
#       -A @{VICTORY_SECTION_MB='64'} -B @{VICTORY_SECTION_MB='2'} -Runs 2
#
# The game's cache/data/log dirs can be kept in the tree (so runs work from a
# sandboxed shell):
#   -CacheDir D:\...\runs\bench-data\revictory\cache
#   -DataDir  D:\...\runs\bench-data\revictory\data
#   -LogDir   D:\...\runs\bench-data\revictory\logs
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$Config = (Join-Path $PSScriptRoot 'bench\downtown_city.toml'),
    [string]$Gpu,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$A = @{},
    [hashtable]$B = @{},
    [int]$Runs = 2,
    [int]$WarmTries = 4,
    [int]$FreshPipelines = 5,
    [switch]$ParseOnly,
    [string]$CacheDir,
    [string]$DataDir,
    [string]$LogDir,
    [string]$Tag = 'ab'
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$outDir = Join-Path $repo "runs\$Tag"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$bench = Join-Path $PSScriptRoot 'bench.ps1'
$common = @{}
if ($CacheDir) { $common['VICTORY_CACHE_DIR'] = $CacheDir }
if ($DataDir) { $common['VICTORY_DATA_DIR'] = $DataDir }
if ($LogDir) { $common['VICTORY_LOG_FILE'] = Join-Path $LogDir 'play-ab.log' }

function Invoke-Bench([hashtable]$more, [string]$name) {
    $all = @{}
    foreach ($k in $common.Keys) { $all[$k] = $common[$k] }
    foreach ($k in $more.Keys) { $all[$k] = $more[$k] }
    $logFile = if ($LogDir) { Join-Path $LogDir "play-ab-$name.log" } else { $null }
    if ($logFile) { $all['VICTORY_LOG_FILE'] = $logFile }
    $out = Join-Path $outDir "$name.txt"
    $params = @{ Exe = $Exe; Build = $Build; Report = $true; More = $all }
    if ($Config) { $params['Config'] = $Config }
    if ($Gpu) { $params['Gpu'] = $Gpu }
    & $bench @params *>&1 | Tee-Object -FilePath $out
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
    $fresh = if ($log -and (Test-Path -LiteralPath $log)) {
        $m = Select-String -Path $log -Pattern '(\d+) compiled fresh' | Select-Object -Last 1
        if ($m) { [int]$m.Matches[0].Groups[1].Value } else { -1 }
    } else { -1 }
    $json = if ($score -and (Test-Path -LiteralPath $score)) { Get-Content -Raw -LiteralPath $score | ConvertFrom-Json } else { $null }
    if ($json) { $json | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $outDir "$name.scorecard.json") }
    [PSCustomObject]@{ Name = $name; Fresh = $fresh; Scorecard = $json }
}

$results = @{}
foreach ($arm in @('A', 'B')) {
    $results[$arm] = [System.Collections.Generic.List[object]]::new()
}

if (-not $ParseOnly) {
    # Warm up: the first runs of a route make its pipelines; measure only once
    # the pipeline library is filling instead of compiling from scratch.
    $warm = $null
    for ($i = 1; $i -le $WarmTries; $i++) {
        Write-Host "Warm-up run $i/$WarmTries (fresh pipelines before it: $(if ($warm) { $warm.Fresh } else { '?' }))" -ForegroundColor Cyan
        $warm = Invoke-Bench @{} "warm$i"
        Write-Host "  compiled fresh: $($warm.Fresh)"
        if ($warm.Fresh -ge 0 -and $warm.Fresh -le $FreshPipelines) { break }
    }

    for ($i = 0; $i -lt $Runs; $i++) {
        $order = if ($i % 2 -eq 0) { @('A', 'B') } else { @('B', 'A') }
        foreach ($arm in $order) {
            $more = if ($arm -eq 'A') { $A } else { $B }
            Write-Host "Measured run $($i + 1)/$Runs, arm $arm" -ForegroundColor Cyan
            $r = Invoke-Bench $more "run$($i + 1)-$arm"
            Write-Host "  fresh: $($r.Fresh)"
            $results[$arm].Add($r)
        }
    }
} else {
    # Re-run only the table from the scorecards a previous run left here.
    foreach ($arm in @('A', 'B')) {
        foreach ($file in Get-ChildItem $outDir -Filter "run*-$arm.scorecard.json" | Sort-Object Name) {
            $results[$arm].Add([PSCustomObject]@{
                Name = $file.BaseName
                Fresh = -1
                Scorecard = (Get-Content -Raw -LiteralPath $file.FullName | ConvertFrom-Json)
            })
        }
    }
}

# Per spot: mean fps and frame-time p95 across the measured runs of each arm.
$agg = @{ A = @{}; B = @{} }
foreach ($arm in @('A', 'B')) {
    foreach ($r in $results[$arm]) {
        if (-not $r.Scorecard) { continue }
        foreach ($spot in $r.Scorecard.spots) {
            $key = [string]$spot.spot
            if (-not $agg[$arm].ContainsKey($key)) {
                $agg[$arm][$key] = [PSCustomObject]@{
                    Fps = [System.Collections.Generic.List[double]]::new()
                    P95 = [System.Collections.Generic.List[double]]::new()
                }
            }
            $agg[$arm][$key].Fps.Add([double]$spot.fps.avg)
            $agg[$arm][$key].P95.Add([double]$spot.frame_ms.p95)
        }
    }
}

$rows = @()
foreach ($spot in ($agg['A'].Keys | Sort-Object)) {
    $aFps = ($agg['A'][$spot].Fps | Measure-Object -Average).Average
    $aP95 = ($agg['A'][$spot].P95 | Measure-Object -Average).Average
    $hasB = $agg['B'].ContainsKey($spot)
    $bFps = if ($hasB) { ($agg['B'][$spot].Fps | Measure-Object -Average).Average } else { $null }
    $bP95 = if ($hasB) { ($agg['B'][$spot].P95 | Measure-Object -Average).Average } else { $null }
    $d = if ($hasB) { (($bFps - $aFps) / $aFps) * 100 } else { $null }
    $rows += [PSCustomObject]@{
        Spot     = $spot
        'A fps'  = [math]::Round($aFps, 2)
        'B fps'  = if ($hasB) { [math]::Round($bFps, 2) } else { '-' }
        'B-A %'  = if ($null -ne $d) { '{0:+0.0;-0.0;0.0}' -f $d } else { '-' }
        'A p95'  = [math]::Round($aP95, 1)
        'B p95'  = if ($hasB) { [math]::Round($bP95, 1) } else { '-' }
        'runs A' = $results['A'].Count
        'runs B' = $results['B'].Count
    }
}
$rows | Format-Table -AutoSize

$failed = @(@($results['A']) + @($results['B']) | Where-Object { -not $_.Scorecard })
if ($failed.Count -gt 0) { Write-Host "Some runs produced no scorecard; see $outDir" -ForegroundColor Yellow }
Write-Host "Scorecards and logs: $outDir"
