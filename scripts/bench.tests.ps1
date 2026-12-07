#requires -Version 5.1
<#
.SYNOPSIS
    Checks for scripts/bench.ps1.

.DESCRIPTION
    Plain PowerShell checks (no Pester dependency):
      - bench.ps1 parses and exposes every documented parameter
      - -DryRun writes parseable JSON and a summary without launching a title
      - two dry runs keep the same schema and metric values
      - -Baseline adds a comparison
      - OutDir below a directory containing .larp-root is refused
      - a dry run does not create the runtime's cache or data folders

    Real runtime validation still needs larp.exe and game_scarlett_master.exe.
    The tests use empty mock files because -DryRun never executes them.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$scriptPath = Join-Path $PSScriptRoot 'bench.ps1'
$script:Failures = New-Object System.Collections.Generic.List[string]
$script:Passes = 0

function Check {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][bool]$Condition,
        [AllowEmptyString()][string]$Detail = ''
    )
    if ($Condition) {
        $script:Passes++
        Write-Host ('PASS  {0}' -f $Name)
    }
    else {
        $script:Failures.Add($Name)
        Write-Host ('FAIL  {0}{1}' -f $Name, $(if ([string]::IsNullOrEmpty($Detail)) { '' } else { ': ' + $Detail }))
    }
}

function Invoke-Bench {
    param([Parameter(Mandatory = $true)][hashtable]$Arguments)
    $hostExe = (Get-Process -Id $PID).Path
    $nativeArguments = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $scriptPath)
    foreach ($key in $Arguments.Keys) {
        $value = $Arguments[$key]
        if ($value -is [bool]) {
            if ($value) {
                $nativeArguments += ('-{0}' -f $key)
            }
        }
        else {
            $nativeArguments += ('-{0}' -f $key)
            $nativeArguments += ([string]$value)
        }
    }
    $previousPreference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & $hostExe @nativeArguments 2>&1
    }
    finally {
        $ErrorActionPreference = $previousPreference
    }
    return [ordered]@{
        code   = $LASTEXITCODE
        output = (($output | Out-String).Trim())
    }
}

function Get-ReportPath {
    param([Parameter(Mandatory = $true)][string]$OutDir)
    $file = Get-ChildItem -LiteralPath $OutDir -Recurse -File -Filter 'report.json' -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($null -eq $file) {
        return $null
    }
    return $file.FullName
}

$root = Join-Path ([System.IO.Path]::GetTempPath()) ('larp-bench-tests-' + [guid]::NewGuid().ToString('N'))
$refuseOut = Join-Path $PSScriptRoot 'bench-test-refusal-output'

try {
    # --- parser and parameter surface -------------------------------------
    $tokens = $null
    $parseErrors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$tokens, [ref]$parseErrors)
    Check 'PowerShell parser accepts bench.ps1' ($parseErrors.Count -eq 0) (($parseErrors | ForEach-Object { $_.Message }) -join '; ')
    $parameterNames = @()
    if ($null -ne $ast.ParamBlock) {
        $parameterNames = @($ast.ParamBlock.Parameters | ForEach-Object { $_.Name.VariablePath.UserPath })
    }
    foreach ($expected in @('RuntimeDir', 'GameDir', 'Profile', 'Seconds', 'OutDir', 'Label', 'Baseline', 'ColdCache', 'LarpExe', 'DryRun', 'DryRunScenario')) {
        Check ('parameter {0}' -f $expected) ($parameterNames -contains $expected) (($parameterNames -join ', '))
    }

    # --- fixtures ----------------------------------------------------------
    $runtime = Join-Path $root 'runtime'
    $game = Join-Path $root 'game'
    New-Item -ItemType Directory -Path (Join-Path $runtime 'bin') -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $runtime 'data\7952987A') -Force | Out-Null
    New-Item -ItemType Directory -Path $game -Force | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $runtime 'bin\larp.exe'), '')
    [System.IO.File]::WriteAllText((Join-Path $game 'game_scarlett_master.exe'), '')
    [System.IO.File]::WriteAllText((Join-Path $runtime 'options.ini'), "stream_budget = default`n")
    [System.IO.File]::WriteAllText((Join-Path $runtime 'data\7952987A\settings.ini'), "[layer]`nkeep_graphics_pipelines = off`n")

    # --- dry run -----------------------------------------------------------
    $out1 = Join-Path $root 'out1'
    $run1 = Invoke-Bench -Arguments @{
        RuntimeDir = $runtime
        GameDir    = $game
        Profile    = 'series-x'
        Seconds    = 5
        OutDir     = $out1
        Label      = 'test'
        DryRun     = $true
    }
    Check 'dry run exits 0' ($run1.code -eq 0) $run1.output
    $report1Path = Get-ReportPath $out1
    Check 'dry run writes report.json' ($null -ne $report1Path)
    $summary1Path = Join-Path (Split-Path -Parent $report1Path) 'summary.md'
    Check 'dry run writes summary.md' (Test-Path -LiteralPath $summary1Path -PathType Leaf)

    $json1Text = [System.IO.File]::ReadAllText($report1Path)
    $json1Bytes = [System.IO.File]::ReadAllBytes($report1Path)
    Check 'report.json has no UTF-8 BOM' ($json1Bytes[0] -eq 0x7B)
    $report1 = $null
    try {
        $report1 = $json1Text | ConvertFrom-Json
        Check 'report.json parses' $true
    }
    catch {
        Check 'report.json parses' $false $_.Exception.Message
    }

    if ($null -ne $report1) {
        Check 'schema_version is 1' ($report1.schema_version -eq 1)
        Check 'dry_run is true' ($report1.dry_run -eq $true)
        Check 'title was not launched' ($report1.run.launched -eq $false)
        Check 'synthetic exit code is 0' ($report1.run.exit_code -eq 0)
        Check 'build hash parsed' ($report1.logs.play_log.build.hash -eq 'b99f876b74d4a77f')
        Check 'console parsed' ($report1.logs.play_log.console.value -eq 'Series X')
        Check 'pipeline input release parsed' ($report1.logs.play_log.pipeline.input_released.made -eq 58003)
        Check 'pipeline blob cache counts parsed' ($report1.logs.play_log.pipeline.input_released.loaded_with_blob -eq 57000)
        Check 'shader cache hits parsed' ($report1.logs.play_log.shaders.cache.hits -eq 120000)
        Check 'shader cache misses parsed' ($report1.logs.play_log.shaders.cache.misses -eq 500)
        Check 'shader replacement counts parsed' ($report1.logs.play_log.shaders.replacements.replaced -eq 7)
        Check 'left-out reason parsed with spaces' (($report1.logs.play_log.pipeline.left_out.reasons -join '|') -eq 'named in LARP_LEAVE_OUT')
        Check 'first present marker found' ($report1.logs.play_log.time_markers.first_present.found -eq $true)
        Check 'explicit title start is reported absent' ($report1.logs.play_log.time_markers.title_start.found -eq $false)
        Check 'old crash log is parsed' ($report1.logs.crashes_log.entries -eq 1)
        Check 'old crash log is not treated as current' ($report1.logs.crashes_log.changed_during_run -eq $false)
        Check 'crash status is ok' ($report1.crash.status -eq 'ok')
        Check 'default dry run is playable from input release' ($report1.run.phase -eq 'playable')
        Check 'default dry run phase reason names the input marker' ($report1.run.phase_reason -match 'input-released marker')
        Check 'settings were hashed' (@($report1.settings.files | Where-Object { $_.path -eq 'options.ini' }).Count -eq 1)

        $summary1 = [System.IO.File]::ReadAllText($summary1Path)
        Check 'summary names the build hash' ($summary1.Contains('b99f876b74d4a77f'))
        Check 'summary redacts usernames from excerpts' (-not $summary1.Contains('BenchUser'))
        Check 'summary redacts absolute paths from excerpts' (-not $summary1.Contains('C:\Users\BenchUser'))
        Check 'summary redacts paths with spaces from excerpts' (-not $summary1.Contains('Larp Folder'))
    }

    # --- run phase: stopped during startup compilation ---------------------
    $out5 = Join-Path $root 'out5'
    $run5 = Invoke-Bench -Arguments @{
        RuntimeDir      = $runtime
        GameDir         = $game
        Profile         = 'series-x'
        Seconds         = 5
        OutDir          = $out5
        Label           = 'startup'
        DryRun          = $true
        DryRunScenario  = 'startup-stopped'
    }
    Check 'startup scenario exits 0' ($run5.code -eq 0) $run5.output
    $report5Path = Get-ReportPath $out5
    $report5 = [System.IO.File]::ReadAllText($report5Path) | ConvertFrom-Json
    $summary5Path = Join-Path (Split-Path -Parent $report5Path) 'summary.md'
    $summary5 = [System.IO.File]::ReadAllText($summary5Path)
    Check 'startup scenario is marked stopped' ($report5.run.stopped_by_harness -eq $true)
    Check 'startup scenario has pipeline activity' ($report5.logs.play_log.pipeline.listed.found -eq $true)
    Check 'startup scenario has no first-frame marker' ($report5.logs.play_log.time_markers.first_frame.found -eq $false)
    Check 'startup scenario has no input-released marker' ($report5.logs.play_log.time_markers.input_released.found -eq $false)
    Check 'startup phase is classified' ($report5.run.phase -eq 'startup')
    Check 'startup phase reason names the missing markers' ($report5.run.phase_reason -match 'no first-frame or input-released marker')
    Check 'startup summary warns about startup/compilation' ($summary5.Contains('startup/compilation'))
    Check 'startup summary says metrics are not playable-state' ($summary5.Contains('not playable-state performance'))

    # --- run phase: first frame is playable --------------------------------
    $out6 = Join-Path $root 'out6'
    $run6 = Invoke-Bench -Arguments @{
        RuntimeDir      = $runtime
        GameDir         = $game
        Profile         = 'series-x'
        Seconds         = 5
        OutDir          = $out6
        Label           = 'first-frame'
        DryRun          = $true
        DryRunScenario  = 'playable-first-frame'
    }
    Check 'first-frame scenario exits 0' ($run6.code -eq 0) $run6.output
    $report6Path = Get-ReportPath $out6
    $report6 = [System.IO.File]::ReadAllText($report6Path) | ConvertFrom-Json
    $summary6Path = Join-Path (Split-Path -Parent $report6Path) 'summary.md'
    $summary6 = [System.IO.File]::ReadAllText($summary6Path)
    Check 'first-frame marker is found' ($report6.logs.play_log.time_markers.first_frame.found -eq $true)
    Check 'first-frame scenario has no input-released marker' ($report6.logs.play_log.time_markers.input_released.found -eq $false)
    Check 'first-frame phase is playable' ($report6.run.phase -eq 'playable')
    Check 'first-frame phase reason names the marker' ($report6.run.phase_reason -match 'first-frame marker')
    Check 'playable summary has no startup warning' (-not $summary6.Contains('did not reach a playable frame'))
    Check 'playable summary has no phase-unknown note' (-not $summary6.Contains('could not be classified'))

    # --- run phase: clean exit without markers -----------------------------
    $out7 = Join-Path $root 'out7'
    $run7 = Invoke-Bench -Arguments @{
        RuntimeDir      = $runtime
        GameDir         = $game
        Profile         = 'series-x'
        Seconds         = 5
        OutDir          = $out7
        Label           = 'clean-no-markers'
        DryRun          = $true
        DryRunScenario  = 'clean-no-markers'
    }
    Check 'clean scenario exits 0' ($run7.code -eq 0) $run7.output
    $report7Path = Get-ReportPath $out7
    $report7 = [System.IO.File]::ReadAllText($report7Path) | ConvertFrom-Json
    $summary7Path = Join-Path (Split-Path -Parent $report7Path) 'summary.md'
    $summary7 = [System.IO.File]::ReadAllText($summary7Path)
    Check 'clean scenario has no first-frame marker' ($report7.logs.play_log.time_markers.first_frame.found -eq $false)
    Check 'clean scenario has no input-released marker' ($report7.logs.play_log.time_markers.input_released.found -eq $false)
    Check 'clean scenario phase is unknown' ($report7.run.phase -eq 'unknown')
    Check 'unknown phase reason is recorded' (-not [string]::IsNullOrEmpty($report7.run.phase_reason))
    Check 'unknown summary says markers were missing' ($summary7.Contains('markers were missing'))
    Check 'unknown summary says the phase could not be classified' ($summary7.Contains('could not be classified'))

    # --- JSON stability ----------------------------------------------------
    $out2 = Join-Path $root 'out2'
    $run2 = Invoke-Bench -Arguments @{
        RuntimeDir = $runtime
        GameDir    = $game
        Profile    = 'series-x'
        Seconds    = 5
        OutDir     = $out2
        Label      = 'test'
        DryRun     = $true
    }
    Check 'second dry run exits 0' ($run2.code -eq 0) $run2.output
    $report2Path = Get-ReportPath $out2
    $json2Text = [System.IO.File]::ReadAllText($report2Path)
    $report2 = $json2Text | ConvertFrom-Json

    $keys1 = @([regex]::Matches($json1Text, '(?m)^  "([^"]+)":') | ForEach-Object { $_.Groups[1].Value })
    $keys2 = @([regex]::Matches($json2Text, '(?m)^  "([^"]+)":') | ForEach-Object { $_.Groups[1].Value })
    Check 'top-level JSON keys and order are stable' (($keys1 -join ',') -eq ($keys2 -join ','))

    $stable1 = [ordered]@{
        pipeline    = $report1.logs.play_log.pipeline
        shaders     = $report1.logs.play_log.shaders
        build       = $report1.logs.play_log.build
        console     = $report1.logs.play_log.console
        settings    = $report1.settings.files
        cache_files = $report1.cache.after.files
        cache_bytes = $report1.cache.after.bytes
        pipeline_files = $report1.cache.after.pipeline.files
        pipeline_bytes = $report1.cache.after.pipeline.bytes
    }
    $stable2 = [ordered]@{
        pipeline    = $report2.logs.play_log.pipeline
        shaders     = $report2.logs.play_log.shaders
        build       = $report2.logs.play_log.build
        console     = $report2.logs.play_log.console
        settings    = $report2.settings.files
        cache_files = $report2.cache.after.files
        cache_bytes = $report2.cache.after.bytes
        pipeline_files = $report2.cache.after.pipeline.files
        pipeline_bytes = $report2.cache.after.pipeline.bytes
    }
    $stableJson1 = ConvertTo-Json -InputObject $stable1 -Depth 20 -Compress
    $stableJson2 = ConvertTo-Json -InputObject $stable2 -Depth 20 -Compress
    Check 'JSON metrics are stable across dry runs' ($stableJson1 -eq $stableJson2)

    # --- baseline ----------------------------------------------------------
    $out3 = Join-Path $root 'out3'
    $run3 = Invoke-Bench -Arguments @{
        RuntimeDir = $runtime
        GameDir    = $game
        Profile    = 'series-x'
        Seconds    = 5
        OutDir     = $out3
        Label      = 'test'
        Baseline   = $report1Path
        DryRun     = $true
    }
    Check 'baseline dry run exits 0' ($run3.code -eq 0) $run3.output
    $report3Path = Get-ReportPath $out3
    $report3 = [System.IO.File]::ReadAllText($report3Path) | ConvertFrom-Json
    Check 'baseline comparison is recorded' ($null -ne $report3.baseline)
    Check 'baseline wall delta is zero' ($report3.baseline.deltas.wall_seconds.delta -eq 0)
    Check 'baseline crash status is recorded' ($report3.baseline.deltas.crash_status.current -eq 'ok')
    Check 'baseline prints a comparison' ($run3.output.Contains('Baseline deltas:'))

    # --- baseline accepts a startup-phase report --------------------------
    $out8 = Join-Path $root 'out8'
    $run8 = Invoke-Bench -Arguments @{
        RuntimeDir = $runtime
        GameDir    = $game
        Profile    = 'series-x'
        Seconds    = 5
        OutDir     = $out8
        Label      = 'baseline-startup'
        Baseline   = $report5Path
        DryRun     = $true
    }
    Check 'startup-phase baseline exits 0' ($run8.code -eq 0) $run8.output
    $report8Path = Get-ReportPath $out8
    $report8 = [System.IO.File]::ReadAllText($report8Path) | ConvertFrom-Json
    Check 'baseline parsing keeps new phase fields' ($report8.baseline.schema_version -eq 1)
    Check 'baseline wall delta uses the startup report' ([math]::Abs([double]$report8.baseline.deltas.wall_seconds.delta + 42.5) -lt 0.001)

    # --- cold cache --------------------------------------------------------
    $out4 = Join-Path $root 'out4'
    $run4 = Invoke-Bench -Arguments @{
        RuntimeDir = $runtime
        GameDir    = $game
        Profile    = 'series-s'
        Seconds    = 5
        OutDir     = $out4
        Label      = 'test-cold'
        ColdCache  = $true
        DryRun     = $true
    }
    Check 'cold-cache dry run exits 0' ($run4.code -eq 0) $run4.output
    $report4Path = Get-ReportPath $out4
    $report4 = [System.IO.File]::ReadAllText($report4Path) | ConvertFrom-Json
    Check 'cold cache is recorded' ($report4.cold_cache -eq $true)
    Check 'cold cache is inside the run folder' ($report4.paths.cache_dir.StartsWith($report4.paths.run_dir))
    Check 'cold cache points pipeline cache at the run' ($report4.run.environment.LARP_PIPELINE_CACHE_DIR -eq (Join-Path $report4.paths.cache_dir 'pipelines'))

    # --- source-tree refusal ----------------------------------------------
    if (Test-Path -LiteralPath $refuseOut) {
        Remove-Item -LiteralPath $refuseOut -Recurse -Force
    }
    $refused = Invoke-Bench -Arguments @{
        RuntimeDir = $runtime
        GameDir    = $game
        Profile    = 'series-x'
        Seconds    = 5
        OutDir     = $refuseOut
        DryRun     = $true
    }
    Check 'source-tree OutDir exits nonzero' ($refused.code -ne 0) $refused.output
    Check 'source-tree OutDir names .larp-root' ($refused.output -match '\.larp-root') $refused.output
    Check 'source-tree OutDir is not created' (-not (Test-Path -LiteralPath $refuseOut))

    # --- dry run leaves the runtime alone ---------------------------------
    Check 'dry run does not create runtime cache' (-not (Test-Path -LiteralPath (Join-Path $runtime 'cache')))
    Check 'dry run does not replace runtime data' (-not (Test-Path -LiteralPath (Join-Path $runtime 'data\7952987A\crashes.log')))
}
finally {
    if (Test-Path -LiteralPath $root) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $refuseOut) {
        Remove-Item -LiteralPath $refuseOut -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Write-Host ''
Write-Host ('{0} passed, {1} failed' -f $script:Passes, $script:Failures.Count)
if ($script:Failures.Count -gt 0) {
    foreach ($failure in $script:Failures) {
        Write-Host ('  failed: {0}' -f $failure)
    }
    exit 1
}
exit 0
