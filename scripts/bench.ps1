#requires -Version 5.1
<#
.SYNOPSIS
    Repeatable local benchmark harness for larp.

.DESCRIPTION
    Runs one title session through larp.exe with a clean LARP_* environment,
    then writes a stable JSON report and a Markdown summary. The harness never
    edits options.ini or settings.ini; it only hashes them before and after.

    The run does not launch the title during -DryRun. Synthetic logs are used
    instead so report generation can be checked without a game install.

.PARAMETER RuntimeDir
    The Larp runtime folder (the folder that contains bin\larp.exe, cache\,
    data\, logs\, and normally options.ini).

.PARAMETER GameDir
    The game dump folder. It must contain game_scarlett_master.exe.

.PARAMETER Profile
    series-x or series-s, passed to larp.exe as --console <profile>.

.PARAMETER Seconds
    Longest run window in seconds. The process is asked to close at the end.

.PARAMETER OutDir
    Where run folders and reports are written. Defaults to
    %LOCALAPPDATA%\larp\bench. Refused below any directory containing
    .larp-root.

.PARAMETER Label
    Short label included in the run folder name and report.

.PARAMETER Baseline
    A previous report.json. Its metrics are compared with this run.

.PARAMETER ColdCache
    Use a new cache folder for this run. The user's normal cache is untouched.

.PARAMETER LarpExe
    Override RuntimeDir\bin\larp.exe.

.PARAMETER DryRun
    Do not launch the title. Write synthetic logs and exercise report output.

.PARAMETER DryRunScenario
    Synthetic log content for -DryRun. Used by scripts/bench.tests.ps1 to
    exercise run.phase values without a game install.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$RuntimeDir,

    [Parameter(Mandatory = $true)]
    [string]$GameDir,

    [ValidateSet('series-s', 'series-x')]
    [string]$Profile = 'series-x',

    [ValidateRange(1, 86400)]
    [int]$Seconds = 180,

    [string]$OutDir = '',

    [string]$Label = '',

    [string]$Baseline = '',

    [switch]$ColdCache,

    [string]$LarpExe = '',

    [switch]$DryRun,

    [ValidateSet('default', 'startup-stopped', 'playable-first-frame', 'clean-no-markers', 'driver-cache')]
    [string]$DryRunScenario = 'default'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:SchemaVersion = 1
$script:HarnessVersion = 1
$script:Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Missing = New-Object System.Collections.Generic.List[string]
$script:RedactPaths = @()

function Resolve-FullPath {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [string]$Base = (Get-Location).Path
    )
    if ([string]::IsNullOrWhiteSpace($Path)) {
        throw 'empty path'
    }
    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }
    return [System.IO.Path]::GetFullPath((Join-Path $Base $Path))
}

function Find-SourceMarker {
    param([Parameter(Mandatory = $true)][string]$Path)
    $current = [System.IO.Path]::GetFullPath($Path)
    if (Test-Path -LiteralPath $current -PathType Leaf) {
        $current = [System.IO.Path]::GetDirectoryName($current)
    }
    while (-not [string]::IsNullOrEmpty($current)) {
        $marker = Join-Path $current '.larp-root'
        if (Test-Path -LiteralPath $marker -PathType Leaf) {
            return $marker
        }
        $parent = [System.IO.Path]::GetDirectoryName($current)
        if ([string]::IsNullOrEmpty($parent) -or $parent -eq $current) {
            break
        }
        $current = $parent
    }
    return $null
}

function Get-FileSha256 {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return $null
    }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            return ([System.BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-', '').ToLowerInvariant()
        }
        finally {
            $stream.Dispose()
        }
    }
    catch {
        return $null
    }
    finally {
        if ($null -ne $sha) {
            $sha.Dispose()
        }
    }
}

function New-Directory {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not [System.IO.Directory]::Exists($Path)) {
        [void][System.IO.Directory]::CreateDirectory($Path)
    }
}

function Write-TextFile {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [AllowEmptyString()][string]$Text
    )
    $parent = [System.IO.Path]::GetDirectoryName($Path)
    if (-not [string]::IsNullOrEmpty($parent)) {
        New-Directory $parent
    }
    [System.IO.File]::WriteAllText($Path, $Text, $script:Utf8NoBom)
}

function Get-DirectoryStats {
    param([Parameter(Mandatory = $true)][string]$Path)
    $stats = [ordered]@{
        path   = $Path
        exists = [System.IO.Directory]::Exists($Path)
        files  = [long]0
        bytes  = [long]0
    }
    if (-not $stats.exists) {
        return $stats
    }
    $sum = Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum
    if ($null -ne $sum) {
        $stats.files = [long]$sum.Count
        if ($null -ne $sum.Sum) {
            $stats.bytes = [long]$sum.Sum
        }
    }
    return $stats
}

function Get-PipelineSnapshot {
    param([Parameter(Mandatory = $true)][string]$CacheDir)
    $pipelineDir = Join-Path $CacheDir 'pipelines'
    $snapshot = [ordered]@{
        path       = $pipelineDir
        exists     = [System.IO.Directory]::Exists($pipelineDir)
        files      = [long]0
        bytes      = [long]0
        known_files = @()
        blob_dirs  = @()
    }
    if (-not $snapshot.exists) {
        return $snapshot
    }
    $sum = Get-ChildItem -LiteralPath $pipelineDir -Recurse -File -Force -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum
    if ($null -ne $sum) {
        $snapshot.files = [long]$sum.Count
        if ($null -ne $sum.Sum) {
            $snapshot.bytes = [long]$sum.Sum
        }
    }
    foreach ($name in @('created-pipelines.bin', 'created-shaders.bin', 'quad-pipelines.txt', 'drawn-pipelines.txt')) {
        $file = Join-Path $pipelineDir $name
        $item = [ordered]@{
            name   = $name
            exists = (Test-Path -LiteralPath $file -PathType Leaf)
            bytes  = [long]0
        }
        if ($item.exists) {
            try {
                $item.bytes = [long](Get-Item -LiteralPath $file -Force).Length
            }
            catch {
                $item.bytes = [long]0
            }
        }
        $snapshot.known_files += $item
    }
    foreach ($dir in @(Get-ChildItem -LiteralPath $pipelineDir -Directory -Filter 'blobs-*' -Force -ErrorAction SilentlyContinue | Sort-Object -Property Name)) {
        $entry = [ordered]@{
            name  = $dir.Name
            files = [long]0
            bytes = [long]0
        }
        $sumDir = Get-ChildItem -LiteralPath $dir.FullName -Recurse -File -Force -ErrorAction SilentlyContinue |
            Measure-Object -Property Length -Sum
        if ($null -ne $sumDir) {
            $entry.files = [long]$sumDir.Count
            if ($null -ne $sumDir.Sum) {
                $entry.bytes = [long]$sumDir.Sum
            }
        }
        $snapshot.blob_dirs += $entry
    }
    return $snapshot
}

function Get-CacheSnapshot {
    param([Parameter(Mandatory = $true)][string]$CacheDir)
    $total = Get-DirectoryStats $CacheDir
    return [ordered]@{
        path     = $CacheDir
        exists   = $total.exists
        files    = $total.files
        bytes    = $total.bytes
        pipeline = Get-PipelineSnapshot $CacheDir
    }
}

function Get-CacheDelta {
    param(
        [Parameter(Mandatory = $true)]$Before,
        [Parameter(Mandatory = $true)]$After
    )
    return [ordered]@{
        files           = [long]$After.files - [long]$Before.files
        bytes           = [long]$After.bytes - [long]$Before.bytes
        pipeline_files  = [long]$After.pipeline.files - [long]$Before.pipeline.files
        pipeline_bytes  = [long]$After.pipeline.bytes - [long]$Before.pipeline.bytes
    }
}

function Get-SettingsHashes {
    param(
        [Parameter(Mandatory = $true)][string]$RuntimeDir,
        [Parameter(Mandatory = $true)][string]$DataDir
    )
    $items = @()
    $options = Join-Path $RuntimeDir 'options.ini'
    $items += [ordered]@{
        path   = 'options.ini'
        exists = (Test-Path -LiteralPath $options -PathType Leaf)
        sha256 = (Get-FileSha256 $options)
    }
    if (Test-Path -LiteralPath $DataDir -PathType Container) {
        foreach ($dir in @(Get-ChildItem -LiteralPath $DataDir -Directory -Force -ErrorAction SilentlyContinue)) {
            $settings = Join-Path $dir.FullName 'settings.ini'
            if (Test-Path -LiteralPath $settings -PathType Leaf) {
                $items += [ordered]@{
                    path   = ('data/{0}/settings.ini' -f $dir.Name)
                    exists = $true
                    sha256 = (Get-FileSha256 $settings)
                }
            }
        }
    }
    return $items
}

function Merge-SettingsHashes {
    param(
        [Parameter(Mandatory = $true)]$Before,
        [Parameter(Mandatory = $true)]$After
    )
    $map = [ordered]@{}
    foreach ($item in @($Before)) {
        $map[$item.path] = [ordered]@{
            path          = $item.path
            exists_before = [bool]$item.exists
            exists_after  = $false
            sha256_before = $item.sha256
            sha256_after  = $null
            changed       = $false
        }
    }
    foreach ($item in @($After)) {
        if (-not $map.Contains($item.path)) {
            $map[$item.path] = [ordered]@{
                path          = $item.path
                exists_before = $false
                exists_after  = $false
                sha256_before = $null
                sha256_after  = $null
                changed       = $false
            }
        }
        $map[$item.path].exists_after = [bool]$item.exists
        $map[$item.path].sha256_after = $item.sha256
    }
    $files = @()
    $keys = @($map.Keys)
    [array]::Sort($keys, [System.StringComparer]::Ordinal)
    foreach ($key in $keys) {
        $entry = $map[$key]
        $entry.changed = ($entry.exists_before -ne $entry.exists_after) -or ($entry.sha256_before -ne $entry.sha256_after)
        $files += $entry
    }
    $changed = $false
    foreach ($entry in $files) {
        if ($entry.changed) {
            $changed = $true
            break
        }
    }
    return [ordered]@{
        files   = $files
        changed = $changed
    }
}

function Get-CrashHashes {
    param([Parameter(Mandatory = $true)][string]$DataDir)
    $map = @{}
    if (-not (Test-Path -LiteralPath $DataDir -PathType Container)) {
        return $map
    }
    foreach ($file in @(Get-ChildItem -LiteralPath $DataDir -Recurse -File -Filter 'crashes.log' -Force -ErrorAction SilentlyContinue)) {
        $map[$file.FullName] = [ordered]@{
            sha256    = (Get-FileSha256 $file.FullName)
            bytes     = [long]$file.Length
            last_write = $file.LastWriteTimeUtc.ToString('o')
        }
    }
    return $map
}

function Get-RedactedExcerpt {
    param(
        [AllowNull()][string]$Text,
        [int]$Max = 240
    )
    if ([string]::IsNullOrWhiteSpace($Text)) {
        return $null
    }
    $clean = $Text -replace "`r?`n", ' '
    $clean = $clean -replace '\x1B\[[0-9;?]*[A-Za-z]', ''
    foreach ($prefix in @($script:RedactPaths)) {
        if (-not [string]::IsNullOrEmpty($prefix)) {
            $clean = [regex]::Replace($clean, [regex]::Escape($prefix), '<path>', [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
        }
    }
    if (-not [string]::IsNullOrEmpty($env:USERNAME)) {
        $clean = $clean -replace [regex]::Escape($env:USERNAME), '<user>'
    }
    $clean = $clean -replace '(?i)\b[A-Z]:\\[^\r\n;"''<>|]*', '<path>'
    $clean = $clean -replace '(?i)\\\\[^\r\n;"''<>|]*', '<path>'
    $clean = $clean.Trim()
    if ($clean.Length -gt $Max) {
        $clean = $clean.Substring(0, $Max) + '...'
    }
    return $clean
}

function Get-Fields {
    param([AllowEmptyString()][string]$Text)
    $fields = @{}
    $regex = [regex]'(?<key>[A-Za-z_][A-Za-z0-9_]*)=(?:"(?<quoted>(?:[^"\\]|\\.)*)"|(?<plain>[^\s]+))'
    foreach ($match in $regex.Matches($Text)) {
        if ($match.Groups['quoted'].Success) {
            $fields[$match.Groups['key'].Value] = $match.Groups['quoted'].Value
        }
        else {
            $fields[$match.Groups['key'].Value] = $match.Groups['plain'].Value
        }
    }
    return $fields
}

function Get-FieldNumber {
    param(
        [Parameter(Mandatory = $true)][hashtable]$Fields,
        [Parameter(Mandatory = $true)][string]$Key
    )
    if (-not $Fields.ContainsKey($Key)) {
        return $null
    }
    $raw = [string]$Fields[$Key]
    if ([string]::IsNullOrWhiteSpace($raw)) {
        return $null
    }
    $value = [double]0
    if ([double]::TryParse($raw, [System.Globalization.NumberStyles]::Float, [System.Globalization.CultureInfo]::InvariantCulture, [ref]$value)) {
        return $value
    }
    return $null
}

function Get-FieldString {
    param(
        [Parameter(Mandatory = $true)][hashtable]$Fields,
        [Parameter(Mandatory = $true)][string]$Key
    )
    if ($Fields.ContainsKey($Key)) {
        return [string]$Fields[$Key]
    }
    return $null
}

function ConvertFrom-TimedText {
    param([AllowNull()][string]$Text)
    $result = [ordered]@{
        found      = $false
        count      = $null
        ms         = $null
        longest_ms = $null
        by_kind    = @()
    }
    if ([string]::IsNullOrWhiteSpace($Text)) {
        return $result
    }
    $totalCount = [long]0
    $totalMs = [double]0
    $longest = [double]0
    $byKind = @()
    foreach ($match in [regex]::Matches($Text, '(?<kind>compute|graphics|mesh)\s+(?<n>\d+)\s+in\s+(?<ms>[0-9.]+)\s+ms,\s+longest\s+(?<longest>[0-9.]+)\s+ms')) {
        $entry = [ordered]@{
            kind       = $match.Groups['kind'].Value
            count      = [long]$match.Groups['n'].Value
            ms         = [double]::Parse($match.Groups['ms'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
            longest_ms = [double]::Parse($match.Groups['longest'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
        }
        $byKind += $entry
        $totalCount += $entry.count
        $totalMs += $entry.ms
        if ($entry.longest_ms -gt $longest) {
            $longest = $entry.longest_ms
        }
    }
    if ($byKind.Count -eq 0) {
        foreach ($match in [regex]::Matches($Text, '(?<n>\d+)\s+in\s+(?<ms>[0-9.]+)\s+ms,\s+longest\s+(?<longest>[0-9.]+)\s+ms')) {
            $totalCount += [long]$match.Groups['n'].Value
            $totalMs += [double]::Parse($match.Groups['ms'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
            $candidate = [double]::Parse($match.Groups['longest'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
            if ($candidate -gt $longest) {
                $longest = $candidate
            }
        }
    }
    $result.found = $true
    $result.count = $totalCount
    $result.ms = $totalMs
    $result.longest_ms = $longest
    $result.by_kind = $byKind
    return $result
}

function ConvertFrom-BlobMb {
    param([AllowNull()][string]$Text)
    $result = [ordered]@{ found = $false; by_kind = @(); total_mb = $null }
    if ([string]::IsNullOrWhiteSpace($Text)) {
        return $result
    }
    $total = [double]0
    foreach ($match in [regex]::Matches($Text, '(?<kind>compute|graphics|mesh)\s+(?<mb>[0-9.]+)')) {
        $mb = [double]::Parse($match.Groups['mb'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
        $result.by_kind += [ordered]@{ kind = $match.Groups['kind'].Value; mb = $mb }
        $total += $mb
    }
    $result.found = $true
    $result.total_mb = $total
    return $result
}

function ConvertFrom-BoolText {
    param([AllowNull()][string]$Text)
    if ([string]::IsNullOrWhiteSpace($Text)) {
        return $null
    }
    switch ($Text.Trim().ToLowerInvariant()) {
        'true' { return $true }
        'false' { return $false }
        '1' { return $true }
        '0' { return $false }
        'yes' { return $true }
        'no' { return $false }
        'on' { return $true }
        'off' { return $false }
        'some' { return $true }
        'none' { return $false }
    }
    return $null
}

function Get-Percentile {
    param(
        [double[]]$Values,
        [Parameter(Mandatory = $true)][double]$Percent
    )
    $items = @($Values | Where-Object { $null -ne $_ } | Sort-Object)
    if ($items.Count -eq 0) {
        return $null
    }
    $rank = [int][math]::Ceiling(($Percent / 100.0) * $items.Count)
    if ($rank -lt 1) {
        $rank = 1
    }
    if ($rank -gt $items.Count) {
        $rank = $items.Count
    }
    return [double]$items[$rank - 1]
}

function New-EmptyStats {
    return [ordered]@{
        count = [long]0
        min   = $null
        max   = $null
        mean  = $null
        p95   = $null
        p99   = $null
    }
}

function Get-SampleStats {
    param([double[]]$Values)
    $result = New-EmptyStats
    $items = @($Values | Where-Object { $null -ne $_ })
    if ($items.Count -eq 0) {
        return $result
    }
    $sorted = @($items | Sort-Object)
    $total = [double]0
    foreach ($item in $sorted) {
        $total += [double]$item
    }
    $result.count = [long]$sorted.Count
    $result.min = [double]$sorted[0]
    $result.max = [double]$sorted[$sorted.Count - 1]
    $result.mean = $total / [double]$sorted.Count
    $result.p95 = Get-Percentile -Values $sorted -Percent 95
    $result.p99 = Get-Percentile -Values $sorted -Percent 99
    return $result
}

function New-FramesReport {
    $result = [ordered]@{
        found        = $false
        kind         = 'frame_report_samples'
        sample_seconds = [long]5
        caveat       = 'Frame-rate lines are logged every 5 seconds and cover all seconds since the previous line; p95/p99 here are sample-based, not per-frame percentiles.'
        count        = [long]0
        samples      = @()
        fps          = (New-EmptyStats)
        ms           = (New-EmptyStats)
        draws        = (New-EmptyStats)
        making       = (New-EmptyStats)
        dropped      = (New-EmptyStats)
        busy         = (New-EmptyStats)
    }
    return $result
}

function New-PipelineWaitsReport {
    return [ordered]@{
        found         = $false
        count         = [long]0
        total_ms      = [double]0
        longest_ms    = [double]0
        first_excerpt = $null
        last_excerpt  = $null
        samples       = @()
        draw_waits    = [ordered]@{
            count         = [long]0
            total_ms      = [double]0
            longest_ms    = [double]0
            first_excerpt = $null
            last_excerpt  = $null
            samples       = @()
        }
        title_waits   = [ordered]@{
            count         = [long]0
            total_ms      = [double]0
            longest_s     = [double]0
            first_excerpt = $null
            last_excerpt  = $null
            samples       = @()
        }
    }
}

function New-TranslationReport {
    return [ordered]@{
        found        = $false
        status       = 'missing'
        reason       = 'no shader translation cache or shader cache statistics line was logged'
        cache        = [ordered]@{
            found        = $false
            entries      = $null
            bytes        = $null
            capacity_mib = $null
            unbounded    = $null
            hits         = $null
            misses       = $null
            evictions    = $null
            reloads      = $null
            line         = $null
        }
        shader_cache = [ordered]@{
            found       = $false
            entries     = $null
            mb          = $null
            capacity_mb = $null
            unbounded   = $null
            hits        = $null
            misses      = $null
            evictions   = $null
            reloads     = $null
            line        = $null
        }
        timing       = [ordered]@{
            found                      = $false
            translating_s              = $null
            waiting_for_translations_s = $null
            line                       = $null
        }
        lines        = @()
    }
}

function New-MemoryReport {
    return [ordered]@{
        found         = $false
        sample_count  = [long]0
        max_private_mb  = $null
        max_resident_mb = $null
        first_excerpt = $null
        last_excerpt  = $null
        samples       = @()
        commit_events = [ordered]@{
            found         = $false
            count         = [long]0
            first_excerpt = $null
            last_excerpt  = $null
            events        = @()
        }
        continuous_commit_headroom = [ordered]@{
            found  = $false
            status = 'needs-instrumentation'
            reason = 'this build logs commit headroom at startup and on low-headroom warnings, not continuously; a continuous series would need new instrumentation'
        }
    }
}

function New-ThreadsReport {
    return [ordered]@{
        found     = $false
        workers   = [ordered]@{
            found     = $false
            workers   = $null
            while_held = $null
            logical   = $null
            ram_gib   = $null
            line      = $null
        }
        placement = [ordered]@{
            found         = $false
            bound         = $false
            none          = $false
            reasons       = @()
            bound_mask    = $null
            free_mask     = $null
            title_threads = $null
            frame_threads = $null
            binds_refused = $null
            larp_cores    = $null
            larp_bg_cores = $null
            priority      = $null
            first_excerpt = $null
            last_excerpt  = $null
            samples       = @()
        }
    }
}

function New-DriverCacheReport {
    return [ordered]@{
        found         = $false
        status        = 'needs-pr'
        reason        = 'PR #966 (driver cache / PSO precompile) is not merged; this build logs no driver cache or PSO precompile line'
        count         = [long]0
        first_excerpt = $null
        last_excerpt  = $null
        lines         = @()
    }
}

function New-DeviceReport {
    return [ordered]@{
        found    = $false
        name     = $null
        vendor   = $null
        vram_mb  = $null
        line     = $null
        excerpt  = $null
    }
}

function New-TimeMarker {
    return [ordered]@{
        found     = $false
        line      = $null
        timestamp = $null
    }
}

function Parse-PlayLog {
    param([Parameter(Mandatory = $true)][string]$Path)

    $result = [ordered]@{
        present       = $false
        path          = $Path
        bytes         = [long]0
        lines         = [long]0
        build         = [ordered]@{ found = $false; label = $null; hash = $null; line = $null }
        console       = [ordered]@{ found = $false; value = $null; line = $null }
        title         = [ordered]@{ found = $false; id = $null; storage = $null; line = $null }
        time_markers  = [ordered]@{
            title_start   = (New-TimeMarker)
            first_frame   = (New-TimeMarker)
            first_present = (New-TimeMarker)
            input_released = (New-TimeMarker)
            title_exit    = (New-TimeMarker)
        }
        pipeline      = [ordered]@{
            listed        = [ordered]@{ found = $false; listed = $null; queued = $null; quad_mask_variants = $null; without_a_stored_shader = $null; ms = $null; line = $null }
            workers       = [ordered]@{ found = $false; workers = $null; while_held = $null; logical = $null; ram_gib = $null; line = $null }
            render_phases = [ordered]@{ found = $false; queued_at_its_start = $null; ms = $null; line = $null }
            input_released = [ordered]@{ found = $false; made = $null; resident_graphics = $null; loaded_with_blob = $null; skipped_with_blob = $null; created_without_blob = $null; line = $null }
            preload       = [ordered]@{ found = $false; made = $null; blobs_not_written = $null; line = $null }
            blobs         = [ordered]@{
                found = $false
                loaded_with_blob = $null
                made_without = $null
                no_entry = $null
                damaged = $null
                refused = $null
                written = $null
                written_mb = $null
                write_failed = $null
                no_blob_from_host = $null
                queue_peak = $null
                writes = (ConvertFrom-TimedText $null)
                get_cached_blob = (ConvertFrom-TimedText $null)
                reads = (ConvertFrom-TimedText $null)
                create_with_blob = (ConvertFrom-TimedText $null)
                create_without = (ConvertFrom-TimedText $null)
                blob_mb = (ConvertFrom-BlobMb $null)
                line = $null
            }
            left_out      = [ordered]@{ count = [long]0; reasons = @(); first_excerpt = $null }
            refused       = [ordered]@{ count = [long]0; first_excerpt = $null }
        }
        shaders       = [ordered]@{
            cache = [ordered]@{ found = $false; hits = $null; misses = $null; line = $null }
            replacements = [ordered]@{ found = $false; replaced = $null; without_translation = $null; refused = $null; untranslated = $null; line = $null }
            replacement_refused = [ordered]@{ count = [long]0; first_excerpt = $null }
            replacement_skipped = [ordered]@{ count = [long]0; first_excerpt = $null }
            cache_open_failures = [ordered]@{ count = [long]0; first_excerpt = $null }
        }
        frames        = (New-FramesReport)
        pipeline_waits = (New-PipelineWaitsReport)
        translation   = (New-TranslationReport)
        memory        = (New-MemoryReport)
        threads       = (New-ThreadsReport)
        driver_cache  = (New-DriverCacheReport)
        device        = (New-DeviceReport)
        issues        = [ordered]@{
            warnings = [ordered]@{ count = [long]0; first_excerpt = $null }
            errors   = [ordered]@{ count = [long]0; first_excerpt = $null }
            stalls   = [ordered]@{ count = [long]0; first_excerpt = $null; last_excerpt = $null }
            device_removals = [ordered]@{ count = [long]0; first_excerpt = $null; last_excerpt = $null; codes = @() }
        }
        exit          = [ordered]@{ title_exit_code = $null; line = $null }
        level_counts  = [ordered]@{ trace = [long]0; debug = [long]0; info = [long]0; warn = [long]0; error = [long]0 }
    }

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return $result
    }

    $result.present = $true
    $file = Get-Item -LiteralPath $Path -Force
    $result.bytes = [long]$file.Length
    $lines = [System.IO.File]::ReadAllLines($Path)
    $result.lines = [long]$lines.Count
    $ansi = [regex]'\x1B\[[0-9;?]*[A-Za-z]'
    $traceWithTime = [regex]'^(?<ts>\d{4}-\d{2}-\d{2}[T ]\S+)\s+(?<level>TRACE|DEBUG|INFO|WARN|ERROR)\s+(?<target>\S+?):\s+(?<msg>.*)$'
    $traceWithoutTime = [regex]'^(?<level>TRACE|DEBUG|INFO|WARN|ERROR)\s+(?<target>\S+?):\s+(?<msg>.*)$'
    $frameRegex = [regex]'^(?<fps>[0-9]+(?:\.[0-9]+)?) fps, (?<ms>[0-9]+(?:\.[0-9]+)?) ms/frame \((?<cpu>[0-9]+(?:\.[0-9]+)?) ms preparing: copies (?<copy_ms>[0-9]+(?:\.[0-9]+)?) ms (?<copy_mb>[0-9]+(?:\.[0-9]+)?) MB; (?<gpu>[0-9]+(?:\.[0-9]+)?) ms on the GPU; (?<back_ms>[0-9]+(?:\.[0-9]+)?) ms copying back (?<back_mb>[0-9]+(?:\.[0-9]+)?) MB\), (?<draws>[0-9]+) draws/frame; dropped per frame: (?<dropped>[0-9]+) without a host pipeline \((?<making>[0-9]+) being made\), (?<indirect>[0-9]+) indirect executions; (?<busy>.+)$'
    $busyRegex = [regex]'the card about (?<pct>[0-9]+(?:\.[0-9]+)?)% busy'
    $lineNo = [long]0

    foreach ($rawLine in $lines) {
        $lineNo++
        $line = $ansi.Replace($rawLine, '')
        $level = $null
        $message = $line
        $timestamp = $null
        $match = $traceWithTime.Match($line)
        if (-not $match.Success) {
            $match = $traceWithoutTime.Match($line)
        }
        if ($match.Success) {
            $level = $match.Groups['level'].Value
            $message = $match.Groups['msg'].Value
            if ($match.Groups['ts'].Success) {
                $timestamp = $match.Groups['ts'].Value
            }
        }

        if ($null -ne $level) {
            switch ($level) {
                'TRACE' { $result.level_counts.trace++ }
                'DEBUG' { $result.level_counts.debug++ }
                'INFO' { $result.level_counts.info++ }
                'WARN' { $result.level_counts.warn++ }
                'ERROR' { $result.level_counts.error++ }
            }
        }

        if (-not $result.build.found -and $line -match '^\s*build\s+(?<label>.+?)\s+\((?<hash>[0-9A-Fa-f]+)\)\s*$') {
            $result.build.found = $true
            $result.build.label = $Matches['label'].Trim()
            $result.build.hash = $Matches['hash'].ToLowerInvariant()
            $result.build.line = $lineNo
        }
        if (-not $result.console.found -and $line -match '^\s*console\s+(?<console>\S.*?)\s*$') {
            $result.console.found = $true
            $result.console.value = $Matches['console'].Trim()
            $result.console.line = $lineNo
        }
        if (-not $result.title.found -and $line -match '^\s*title\s+(?<id>[0-9A-Fa-f]{8}),\s*(?<rest>.*)$') {
            $result.title.found = $true
            $result.title.id = $Matches['id'].ToUpperInvariant()
            $result.title.storage = $Matches['rest'].Trim()
            $result.title.line = $lineNo
        }
        if ($line -match '^\s*title exited with\s+(?<code>-?\d+)\s*$') {
            $result.exit.title_exit_code = [long]$Matches['code']
            $result.exit.line = $lineNo
            $result.time_markers.title_exit.found = $true
            $result.time_markers.title_exit.line = $lineNo
            $result.time_markers.title_exit.timestamp = $timestamp
        }

        $fields = @{}
        if ($message.Contains('=')) {
            $fields = Get-Fields $message
        }

        $frame = $frameRegex.Match($message)
        if ($frame.Success) {
            $busyValue = $null
            $busyMatch = $busyRegex.Match($frame.Groups['busy'].Value)
            if ($busyMatch.Success) {
                $busyValue = [double]::Parse($busyMatch.Groups['pct'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
            }
            $sample = [ordered]@{
                fps       = [double]::Parse($frame.Groups['fps'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                ms        = [double]::Parse($frame.Groups['ms'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                draws     = [long]$frame.Groups['draws'].Value
                making    = [long]$frame.Groups['making'].Value
                dropped   = [long]$frame.Groups['dropped'].Value
                busy      = $busyValue
                cpu_ms    = [double]::Parse($frame.Groups['cpu'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                copy_ms   = [double]::Parse($frame.Groups['copy_ms'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                copy_mb   = [double]::Parse($frame.Groups['copy_mb'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                gpu_ms    = [double]::Parse($frame.Groups['gpu'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                back_ms   = [double]::Parse($frame.Groups['back_ms'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                back_mb   = [double]::Parse($frame.Groups['back_mb'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
                indirect  = [long]$frame.Groups['indirect'].Value
                busy_text = $frame.Groups['busy'].Value
                line      = $lineNo
                timestamp = $timestamp
                excerpt   = (Get-RedactedExcerpt $line)
            }
            $result.frames.samples += $sample
            $result.frames.count = [long]$result.frames.samples.Count
            $result.frames.found = $true
        }

        if ($message -match '^pipeline: a draw or dispatch waited for its pipeline in play') {
            $waited = [ordered]@{
                kind                       = 'draw_wait'
                ms                         = (Get-FieldNumber $fields 'ms')
                made_by_this_thread        = (ConvertFrom-BoolText (Get-FieldString $fields 'made_by_this_thread'))
                compute                    = (ConvertFrom-BoolText (Get-FieldString $fields 'compute'))
                lasting                    = (ConvertFrom-BoolText (Get-FieldString $fields 'lasting'))
                nth                        = (Get-FieldNumber $fields 'nth')
                frame                      = (Get-FieldNumber $fields 'frame')
                pso                        = (Get-FieldString $fields 'pso')
                quad                       = (ConvertFrom-BoolText (Get-FieldString $fields 'quad'))
                created_in_play            = (Get-FieldNumber $fields 'created_in_play')
                created_in_play_from_blob  = (Get-FieldNumber $fields 'created_in_play_from_blob')
                from_blob_driver_ms        = (Get-FieldNumber $fields 'from_blob_driver_ms')
                from_blob_longest_ms       = (Get-FieldNumber $fields 'from_blob_longest_ms')
                created_in_play_compiled   = (Get-FieldNumber $fields 'created_in_play_compiled')
                compiled_driver_ms         = (Get-FieldNumber $fields 'compiled_driver_ms')
                compiled_longest_ms        = (Get-FieldNumber $fields 'compiled_longest_ms')
                blocked_ms_total           = (Get-FieldNumber $fields 'blocked_ms_total')
                line                       = $lineNo
                timestamp                  = $timestamp
                excerpt                    = (Get-RedactedExcerpt $line)
            }
            $result.pipeline_waits.samples += $waited
            $result.pipeline_waits.draw_waits.samples += $waited
            $result.pipeline_waits.draw_waits.count = [long]$result.pipeline_waits.draw_waits.samples.Count
            if ($null -ne $waited.ms) {
                $result.pipeline_waits.draw_waits.total_ms += [double]$waited.ms
                if ([double]$waited.ms -gt $result.pipeline_waits.draw_waits.longest_ms) {
                    $result.pipeline_waits.draw_waits.longest_ms = [double]$waited.ms
                }
            }
            if ($null -eq $result.pipeline_waits.draw_waits.first_excerpt) {
                $result.pipeline_waits.draw_waits.first_excerpt = $waited.excerpt
            }
            $result.pipeline_waits.draw_waits.last_excerpt = $waited.excerpt
            $result.pipeline_waits.found = $true
        }
        elseif ($message -match '^pipelines: title threads waited for pipelines being made') {
            $episode = [ordered]@{
                kind                     = 'title_waits'
                waits                    = (Get-FieldNumber $fields 'waits')
                longest_s                = (Get-FieldNumber $fields 'longest_s')
                still_being_made         = (Get-FieldNumber $fields 'still_being_made')
                pipelines_made_meanwhile = (Get-FieldNumber $fields 'pipelines_made_meanwhile')
                made_by_title_threads    = (Get-FieldNumber $fields 'made_by_title_threads')
                blocked_ms_total         = (Get-FieldNumber $fields 'blocked_ms_total')
                created_in_play          = (Get-FieldNumber $fields 'created_in_play')
                created_in_play_from_blob = (Get-FieldNumber $fields 'created_in_play_from_blob')
                from_blob_driver_ms      = (Get-FieldNumber $fields 'from_blob_driver_ms')
                from_blob_longest_ms     = (Get-FieldNumber $fields 'from_blob_longest_ms')
                created_in_play_compiled = (Get-FieldNumber $fields 'created_in_play_compiled')
                compiled_driver_ms       = (Get-FieldNumber $fields 'compiled_driver_ms')
                compiled_longest_ms      = (Get-FieldNumber $fields 'compiled_longest_ms')
                line                     = $lineNo
                timestamp                = $timestamp
                excerpt                  = (Get-RedactedExcerpt $line)
            }
            $result.pipeline_waits.samples += $episode
            $result.pipeline_waits.title_waits.samples += $episode
            $result.pipeline_waits.title_waits.count = [long]$result.pipeline_waits.title_waits.samples.Count
            if ($null -ne $episode.blocked_ms_total) {
                $result.pipeline_waits.title_waits.total_ms += [double]$episode.blocked_ms_total
            }
            if ($null -ne $episode.longest_s -and [double]$episode.longest_s -gt $result.pipeline_waits.title_waits.longest_s) {
                $result.pipeline_waits.title_waits.longest_s = [double]$episode.longest_s
            }
            if ($null -eq $result.pipeline_waits.title_waits.first_excerpt) {
                $result.pipeline_waits.title_waits.first_excerpt = $episode.excerpt
            }
            $result.pipeline_waits.title_waits.last_excerpt = $episode.excerpt
            $result.pipeline_waits.found = $true
        }

        if ($message -match '^shader translation cache') {
            $cache = $result.translation.cache
            $cache.found = $true
            $cache.entries = (Get-FieldNumber $fields 'entries')
            $cache.bytes = (Get-FieldNumber $fields 'bytes')
            $cache.capacity_mib = (Get-FieldNumber $fields 'capacity_mib')
            $cache.unbounded = (ConvertFrom-BoolText (Get-FieldString $fields 'unbounded'))
            $cache.hits = (Get-FieldNumber $fields 'hits')
            $cache.misses = (Get-FieldNumber $fields 'misses')
            $cache.evictions = (Get-FieldNumber $fields 'evictions')
            $cache.reloads = (Get-FieldNumber $fields 'reloads')
            $cache.line = $lineNo
            $result.translation.lines += (Get-RedactedExcerpt $line)
        }

        $shaderCacheKeys = @(
            'shader_cache_entries', 'shader_cache_mb', 'shader_cache_capacity_mb', 'shader_cache_unbounded',
            'shader_cache_hits', 'shader_cache_misses', 'shader_cache_evictions', 'shader_cache_reloads'
        )
        $shaderCacheSeen = $false
        foreach ($key in $shaderCacheKeys) {
            if ($fields.ContainsKey($key)) {
                $shaderCacheSeen = $true
            }
        }
        if ($shaderCacheSeen) {
            $sc = $result.translation.shader_cache
            $sc.found = $true
            $sc.entries = (Get-FieldNumber $fields 'shader_cache_entries')
            $sc.mb = (Get-FieldNumber $fields 'shader_cache_mb')
            $sc.capacity_mb = (Get-FieldNumber $fields 'shader_cache_capacity_mb')
            $sc.unbounded = (ConvertFrom-BoolText (Get-FieldString $fields 'shader_cache_unbounded'))
            $sc.hits = (Get-FieldNumber $fields 'shader_cache_hits')
            $sc.misses = (Get-FieldNumber $fields 'shader_cache_misses')
            $sc.evictions = (Get-FieldNumber $fields 'shader_cache_evictions')
            $sc.reloads = (Get-FieldNumber $fields 'shader_cache_reloads')
            $sc.line = $lineNo
        }

        if ($fields.ContainsKey('translating_s') -or $fields.ContainsKey('waiting_for_translations_s')) {
            $timing = $result.translation.timing
            $timing.found = $true
            $timing.translating_s = (Get-FieldNumber $fields 'translating_s')
            $timing.waiting_for_translations_s = (Get-FieldNumber $fields 'waiting_for_translations_s')
            $timing.line = $lineNo
        }

        if ($message -match '^memory: process (?<private>[0-9]+(?:\.[0-9]+)?) MB private') {
            $privateMb = [double]::Parse($Matches['private'], [System.Globalization.CultureInfo]::InvariantCulture)
            $residentMb = $privateMb
            $residentMatch = [regex]::Match($message, '^memory: process (?<private>[0-9]+(?:\.[0-9]+)?) MB private and (?<resident>[0-9]+(?:\.[0-9]+)?) MB resident')
            if ($residentMatch.Success) {
                $residentMb = [double]::Parse($residentMatch.Groups['resident'].Value, [System.Globalization.CultureInfo]::InvariantCulture)
            }
            $memory = [ordered]@{
                private_mb  = $privateMb
                resident_mb = $residentMb
                line        = $lineNo
                timestamp   = $timestamp
                excerpt     = (Get-RedactedExcerpt $line)
            }
            $result.memory.samples += $memory
            $result.memory.sample_count = [long]$result.memory.samples.Count
            $result.memory.found = $true
            if ($null -eq $result.memory.max_private_mb -or $privateMb -gt [double]$result.memory.max_private_mb) {
                $result.memory.max_private_mb = $privateMb
            }
            if ($null -eq $result.memory.max_resident_mb -or $residentMb -gt [double]$result.memory.max_resident_mb) {
                $result.memory.max_resident_mb = $residentMb
            }
            if ($null -eq $result.memory.first_excerpt) {
                $result.memory.first_excerpt = $memory.excerpt
            }
            $result.memory.last_excerpt = $memory.excerpt
        }

        if ($message -match 'Windows commit headroom fell below' -or $message -match '^resident graphics pipelines: Windows commit headroom is low') {
            $kind = 'commit_headroom_low'
            if ($message -match 'Windows commit headroom fell below') {
                $kind = 'retention_pause'
            }
            $event = [ordered]@{
                kind             = $kind
                used_mib         = (Get-FieldNumber $fields 'used_mib')
                limit_mib        = (Get-FieldNumber $fields 'limit_mib')
                headroom_mib     = (Get-FieldNumber $fields 'headroom_mib')
                floor_mib        = (Get-FieldNumber $fields 'floor_mib')
                warning_below_mib = (Get-FieldNumber $fields 'warning_below_mib')
                phase            = (Get-FieldString $fields 'phase')
                line             = $lineNo
                timestamp        = $timestamp
                excerpt          = (Get-RedactedExcerpt $line)
            }
            $result.memory.commit_events.events += $event
            $result.memory.commit_events.count = [long]$result.memory.commit_events.events.Count
            $result.memory.commit_events.found = $true
            if ($null -eq $result.memory.commit_events.first_excerpt) {
                $result.memory.commit_events.first_excerpt = $event.excerpt
            }
            $result.memory.commit_events.last_excerpt = $event.excerpt
        }

        if ($message -match '^thread placement:') {
            $placement = $result.threads.placement
            $placement.found = $true
            $excerpt = Get-RedactedExcerpt $line
            $placement.samples += [ordered]@{ line = $lineNo; timestamp = $timestamp; excerpt = $excerpt }
            if ($null -eq $placement.first_excerpt) {
                $placement.first_excerpt = $excerpt
            }
            $placement.last_excerpt = $excerpt
            if ($message -match 'bound to the better cores so far:\s*(?<title>\d+) title threads,\s*(?<frame>\d+) of the layer''s frame threads;\s*(?<refused>\d+) binds refused') {
                $placement.bound = $true
                $placement.title_threads = [long]$Matches['title']
                $placement.frame_threads = [long]$Matches['frame']
                $placement.binds_refused = [long]$Matches['refused']
            }
            if ($message -match "are bound to the host's better cores") {
                $placement.bound = $true
                $placement.bound_mask = (Get-FieldString $fields 'bound')
                $placement.free_mask = (Get-FieldString $fields 'free')
            }
            if ($message -match 'nothing is bound') {
                $placement.none = $true
                $placement.reasons += $excerpt
            }
            elseif ($message -match 'not passed on') {
                $placement.reasons += $excerpt
            }
            elseif ($message -match 'refused to bind') {
                $placement.reasons += $excerpt
            }
            if ($message -match 'LARP_CORES=(?<value>[^\s;]+)') {
                $placement.larp_cores = $Matches['value']
            }
            if ($message -match 'LARP_BG_CORES=(?<value>[^\s;]+)') {
                $placement.larp_bg_cores = $Matches['value']
            }
            if ($message -match '\bpriority=(?<value>[^\s;]+)') {
                $placement.priority = $Matches['value']
            }
        }

        if ($message -match '(?i)driver[ -]cache|pso precompile|LARP_PSO_PRECOMPILE') {
            $driverCache = $result.driver_cache
            $driverCache.found = $true
            $driverCache.status = 'captured'
            $driverCache.reason = 'driver cache / PSO precompile line found in the log'
            $driverCache.count = [long]$driverCache.count + 1
            $excerpt = Get-RedactedExcerpt $line
            $driverCache.lines += $excerpt
            if ($null -eq $driverCache.first_excerpt) {
                $driverCache.first_excerpt = $excerpt
            }
            $driverCache.last_excerpt = $excerpt
        }

        if (-not $result.device.found -and $message -match '^host device: selected') {
            $deviceMatch = [regex]::Match($message, '^host device: selected.*?\badapter=(?<adapter>.+?)\s+vendor=(?<vendor>\S+)\s+vram_mb=(?<vram>\d+)')
            $result.device.found = $true
            $result.device.line = $lineNo
            $result.device.excerpt = Get-RedactedExcerpt $line
            if ($deviceMatch.Success) {
                $result.device.name = $deviceMatch.Groups['adapter'].Value
                $result.device.vendor = $deviceMatch.Groups['vendor'].Value
                $result.device.vram_mb = [long]$deviceMatch.Groups['vram'].Value
            }
            else {
                $result.device.name = (Get-FieldString $fields 'adapter')
                $result.device.vendor = (Get-FieldString $fields 'vendor')
                $result.device.vram_mb = (Get-FieldNumber $fields 'vram_mb')
            }
        }

        if ($message -match '^pipelines: those of the title''s creations in earlier runs are queued') {
            $result.pipeline.listed.found = $true
            $result.pipeline.listed.listed = (Get-FieldNumber $fields 'listed')
            $result.pipeline.listed.queued = (Get-FieldNumber $fields 'queued')
            $result.pipeline.listed.quad_mask_variants = (Get-FieldNumber $fields 'quad_mask_variants')
            $result.pipeline.listed.without_a_stored_shader = (Get-FieldNumber $fields 'without_a_stored_shader')
            $result.pipeline.listed.ms = (Get-FieldNumber $fields 'ms')
            $result.pipeline.listed.line = $lineNo
        }
        elseif ($message -match '^host pipeline workers: started') {
            $result.pipeline.workers.found = $true
            $result.pipeline.workers.workers = (Get-FieldNumber $fields 'workers')
            $result.pipeline.workers.while_held = (Get-FieldNumber $fields 'while_held')
            $result.pipeline.workers.logical = (Get-FieldNumber $fields 'logical')
            $ram = Get-FieldString $fields 'ram_gib'
            $result.pipeline.workers.ram_gib = $ram
            $result.pipeline.workers.line = $lineNo
        }
        elseif ($message -match '^pipelines: the title''s render phases are built') {
            $result.pipeline.render_phases.found = $true
            $result.pipeline.render_phases.queued_at_its_start = (Get-FieldNumber $fields 'queued_at_its_start')
            $result.pipeline.render_phases.ms = (Get-FieldNumber $fields 'ms')
            $result.pipeline.render_phases.line = $lineNo
        }
        elseif ($message -match '^pipelines: every queued one is made, the title gets its input') {
            $result.pipeline.input_released.found = $true
            $result.pipeline.input_released.made = (Get-FieldNumber $fields 'made')
            $result.pipeline.input_released.resident_graphics = (Get-FieldNumber $fields 'resident_graphics')
            $result.pipeline.input_released.loaded_with_blob = (Get-FieldNumber $fields 'loaded_with_blob')
            $result.pipeline.input_released.skipped_with_blob = (Get-FieldNumber $fields 'skipped_with_blob')
            $result.pipeline.input_released.created_without_blob = (Get-FieldNumber $fields 'created_without_blob')
            $result.pipeline.input_released.line = $lineNo
            if (-not $result.time_markers.input_released.found) {
                $result.time_markers.input_released.found = $true
                $result.time_markers.input_released.line = $lineNo
                $result.time_markers.input_released.timestamp = $timestamp
            }
        }
        elseif ($message -match '^pipelines: preload done, leaving') {
            $result.pipeline.preload.found = $true
            $result.pipeline.preload.made = (Get-FieldNumber $fields 'made')
            $result.pipeline.preload.blobs_not_written = (Get-FieldNumber $fields 'blobs_not_written')
            $result.pipeline.preload.line = $lineNo
        }
        elseif ($message -match '^pipeline blobs since the start:') {
            $result.pipeline.blobs.found = $true
            $result.pipeline.blobs.loaded_with_blob = (Get-FieldNumber $fields 'loaded_with_blob')
            $result.pipeline.blobs.made_without = (Get-FieldNumber $fields 'made_without')
            $result.pipeline.blobs.no_entry = (Get-FieldNumber $fields 'no_entry')
            $result.pipeline.blobs.damaged = (Get-FieldNumber $fields 'damaged')
            $result.pipeline.blobs.refused = (Get-FieldNumber $fields 'refused')
            $result.pipeline.blobs.written = (Get-FieldNumber $fields 'written')
            $result.pipeline.blobs.written_mb = (Get-FieldNumber $fields 'written_mb')
            $result.pipeline.blobs.write_failed = (Get-FieldNumber $fields 'write_failed')
            $result.pipeline.blobs.no_blob_from_host = (Get-FieldNumber $fields 'no_blob_from_host')
            $result.pipeline.blobs.queue_peak = (Get-FieldNumber $fields 'queue_peak')
            $result.pipeline.blobs.writes = (ConvertFrom-TimedText (Get-FieldString $fields 'writes'))
            $result.pipeline.blobs.get_cached_blob = (ConvertFrom-TimedText (Get-FieldString $fields 'get_cached_blob'))
            $result.pipeline.blobs.reads = (ConvertFrom-TimedText (Get-FieldString $fields 'reads'))
            $result.pipeline.blobs.create_with_blob = (ConvertFrom-TimedText (Get-FieldString $fields 'create_with_blob'))
            $result.pipeline.blobs.create_without = (ConvertFrom-TimedText (Get-FieldString $fields 'create_without'))
            $result.pipeline.blobs.blob_mb = (ConvertFrom-BlobMb (Get-FieldString $fields 'blob_mb'))
            $result.pipeline.blobs.line = $lineNo
        }
        elseif ($message -match '^pipeline: left out') {
            $result.pipeline.left_out.count++
            $reason = Get-FieldString $fields 'reason'
            if ($message -match '\breason="(?<reasonText>(?:[^"\\]|\\.)*)"') {
                $reason = $Matches['reasonText']
            }
            elseif ($message -match '\breason=(?<reasonText>.+?)\s*$') {
                $reason = $Matches['reasonText']
            }
            if (-not [string]::IsNullOrEmpty($reason) -and ($result.pipeline.left_out.reasons -notcontains $reason)) {
                $result.pipeline.left_out.reasons += $reason
            }
            if ($null -eq $result.pipeline.left_out.first_excerpt) {
                $result.pipeline.left_out.first_excerpt = Get-RedactedExcerpt $line
            }
        }

        if ($message -match '^shaders: from the cache and translated so far') {
            $result.shaders.cache.found = $true
            $result.shaders.cache.hits = (Get-FieldNumber $fields 'hits')
            $result.shaders.cache.misses = (Get-FieldNumber $fields 'misses')
            $result.shaders.cache.line = $lineNo
        }
        elseif ($message -match '^shader replacements since the start:') {
            $result.shaders.replacements.found = $true
            $result.shaders.replacements.replaced = (Get-FieldNumber $fields 'replaced')
            $result.shaders.replacements.without_translation = (Get-FieldNumber $fields 'without_translation')
            $result.shaders.replacements.refused = (Get-FieldNumber $fields 'refused')
            $result.shaders.replacements.untranslated = (Get-FieldNumber $fields 'untranslated')
            $result.shaders.replacements.line = $lineNo
        }
        elseif ($message -match '^shader replacement refused:') {
            $result.shaders.replacement_refused.count++
            if ($null -eq $result.shaders.replacement_refused.first_excerpt) {
                $result.shaders.replacement_refused.first_excerpt = Get-RedactedExcerpt $line
            }
        }
        elseif ($message -match '^shader replacement skipped') {
            $result.shaders.replacement_skipped.count++
            if ($null -eq $result.shaders.replacement_skipped.first_excerpt) {
                $result.shaders.replacement_skipped.first_excerpt = Get-RedactedExcerpt $line
            }
        }
        elseif ($message -match '^shader cache: cannot be opened') {
            $result.shaders.cache_open_failures.count++
            if ($null -eq $result.shaders.cache_open_failures.first_excerpt) {
                $result.shaders.cache_open_failures.first_excerpt = Get-RedactedExcerpt $line
            }
        }

        if ($level -eq 'WARN' -and $message -match 'host (pipeline|root signature|mesh pipeline): refused|rectangle geometry stage: not made') {
            $result.pipeline.refused.count++
            if ($null -eq $result.pipeline.refused.first_excerpt) {
                $result.pipeline.refused.first_excerpt = Get-RedactedExcerpt $line
            }
        }

        if ($message -match '^title: exits') {
            $code = Get-FieldNumber $fields 'code'
            if ($null -ne $code) {
                $result.exit.title_exit_code = [long]$code
                $result.exit.line = $lineNo
            }
            $result.time_markers.title_exit.found = $true
            $result.time_markers.title_exit.line = $lineNo
            $result.time_markers.title_exit.timestamp = $timestamp
        }

        if ($level -eq 'WARN' -and $message -match '^stall:') {
            $result.issues.stalls.count++
            $excerpt = Get-RedactedExcerpt $line
            if ($null -eq $result.issues.stalls.first_excerpt) {
                $result.issues.stalls.first_excerpt = $excerpt
            }
            $result.issues.stalls.last_excerpt = $excerpt
        }

        if ($message -match '(?i)device removal:|device removed|DXGI_ERROR_DEVICE_REMOVED|DXGI_ERROR_DEVICE_HUNG|0x887A0005|0x887A0006') {
            $result.issues.device_removals.count++
            $excerpt = Get-RedactedExcerpt $line
            if ($null -eq $result.issues.device_removals.first_excerpt) {
                $result.issues.device_removals.first_excerpt = $excerpt
            }
            $result.issues.device_removals.last_excerpt = $excerpt
            foreach ($codeMatch in [regex]::Matches($line, '(?i)0x887A000[56]')) {
                $codeText = $codeMatch.Value.ToUpperInvariant()
                if ($result.issues.device_removals.codes -notcontains $codeText) {
                    $result.issues.device_removals.codes += $codeText
                }
            }
        }

        if ($level -eq 'WARN') {
            $result.issues.warnings.count++
            if ($null -eq $result.issues.warnings.first_excerpt) {
                $result.issues.warnings.first_excerpt = Get-RedactedExcerpt $line
            }
        }
        elseif ($level -eq 'ERROR') {
            $result.issues.errors.count++
            if ($null -eq $result.issues.errors.first_excerpt) {
                $result.issues.errors.first_excerpt = Get-RedactedExcerpt $line
            }
        }

        if (-not $result.time_markers.title_start.found -and $message -match '(?i)^title(?:\s*:\s*|\s+)(?:starts?|started)\b') {
            $result.time_markers.title_start.found = $true
            $result.time_markers.title_start.line = $lineNo
            $result.time_markers.title_start.timestamp = $timestamp
        }
        if (-not $result.time_markers.first_frame.found -and $message -match '(?i)\bfirst frame\b') {
            $result.time_markers.first_frame.found = $true
            $result.time_markers.first_frame.line = $lineNo
            $result.time_markers.first_frame.timestamp = $timestamp
        }
        if (-not $result.time_markers.first_present.found -and $message -match '^present:') {
            $result.time_markers.first_present.found = $true
            $result.time_markers.first_present.line = $lineNo
            $result.time_markers.first_present.timestamp = $timestamp
        }
    }

    if ($result.frames.samples.Count -gt 0) {
        $result.frames.count = [long]$result.frames.samples.Count
        $result.frames.fps = Get-SampleStats -Values @($result.frames.samples | ForEach-Object { [double]$_.fps })
        $result.frames.ms = Get-SampleStats -Values @($result.frames.samples | ForEach-Object { [double]$_.ms })
        $result.frames.draws = Get-SampleStats -Values @($result.frames.samples | ForEach-Object { [double]$_.draws })
        $result.frames.making = Get-SampleStats -Values @($result.frames.samples | ForEach-Object { [double]$_.making })
        $result.frames.dropped = Get-SampleStats -Values @($result.frames.samples | ForEach-Object { [double]$_.dropped })
        $result.frames.busy = Get-SampleStats -Values @($result.frames.samples | ForEach-Object { if ($null -ne $_.busy) { [double]$_.busy } })
    }

    if ($result.pipeline_waits.samples.Count -gt 0) {
        $result.pipeline_waits.count = [long]$result.pipeline_waits.samples.Count
        $result.pipeline_waits.total_ms = [double]$result.pipeline_waits.draw_waits.total_ms + [double]$result.pipeline_waits.title_waits.total_ms
        $longest = [double]$result.pipeline_waits.draw_waits.longest_ms
        $titleLongest = [double]$result.pipeline_waits.title_waits.longest_s * 1000.0
        if ($titleLongest -gt $longest) {
            $longest = $titleLongest
        }
        $result.pipeline_waits.longest_ms = $longest
        $result.pipeline_waits.first_excerpt = $result.pipeline_waits.samples[0].excerpt
        $result.pipeline_waits.last_excerpt = $result.pipeline_waits.samples[$result.pipeline_waits.samples.Count - 1].excerpt
    }

    if ($result.translation.cache.found -or $result.translation.shader_cache.found -or $result.translation.timing.found) {
        $result.translation.found = $true
        $result.translation.status = 'captured'
        $parts = @()
        if ($result.translation.cache.found) { $parts += 'shader translation cache line' }
        if ($result.translation.shader_cache.found) { $parts += 'shader_cache_* fields' }
        if ($result.translation.timing.found) { $parts += 'translation timing fields' }
        $result.translation.reason = ('found ' + ($parts -join ', '))
    }

    $result.threads.workers = $result.pipeline.workers
    $result.threads.found = [bool]$result.threads.workers.found -or [bool]$result.threads.placement.found

    return $result
}

function New-CrashReport {
    return [ordered]@{
        present             = $false
        path                = $null
        bytes               = [long]0
        entries             = [long]0
        exception_codes     = @()
        last_exception      = $null
        changed_during_run  = $false
        excerpt             = $null
    }
}

function Parse-CrashLog {
    param(
        [AllowNull()][string]$Path,
        [hashtable]$BeforeHashes = @{}
    )
    $result = New-CrashReport
    if ([string]::IsNullOrEmpty($Path) -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return $result
    }
    $result.present = $true
    $result.path = $Path
    $file = Get-Item -LiteralPath $Path -Force
    $result.bytes = [long]$file.Length
    $text = [System.IO.File]::ReadAllText($Path)
    $result.entries = [long]([regex]::Matches($text, '(?m)^unix time \d+, process \d+\r?$')).Count
    $codes = @()
    foreach ($match in [regex]::Matches($text, '(?i)(?:unhandled exception|exception code)\s+0x(?<code>[0-9A-Fa-f]+)')) {
        $code = '0x' + $match.Groups['code'].Value.ToUpperInvariant()
        if ($codes -notcontains $code) {
            $codes += $code
        }
    }
    $result.exception_codes = $codes
    $exceptionLines = @([regex]::Matches($text, '(?im)^.*(?:unhandled exception|exception code|panic on thread).*$'))
    if ($exceptionLines.Count -gt 0) {
        $last = $exceptionLines[$exceptionLines.Count - 1].Value
        $result.last_exception = Get-RedactedExcerpt $last
        $result.excerpt = $result.last_exception
    }
    $before = $null
    if ($BeforeHashes.ContainsKey($Path)) {
        $before = $BeforeHashes[$Path]
    }
    $afterHash = Get-FileSha256 $Path
    if ($null -eq $before) {
        $result.changed_during_run = $true
    }
    elseif ($before.sha256 -ne $afterHash) {
        $result.changed_during_run = $true
    }
    return $result
}

function Select-CrashFile {
    param(
        [Parameter(Mandatory = $true)][string]$DataDir,
        [AllowNull()][string]$TitleId,
        [hashtable]$BeforeHashes = @{}
    )
    if (-not (Test-Path -LiteralPath $DataDir -PathType Container)) {
        return $null
    }
    if (-not [string]::IsNullOrEmpty($TitleId)) {
        $candidate = Join-Path (Join-Path $DataDir $TitleId) 'crashes.log'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }
    $files = @(Get-ChildItem -LiteralPath $DataDir -Recurse -File -Filter 'crashes.log' -Force -ErrorAction SilentlyContinue |
        Sort-Object -Property LastWriteTimeUtc -Descending)
    if ($files.Count -eq 0) {
        return $null
    }
    foreach ($file in $files) {
        if ($BeforeHashes.ContainsKey($file.FullName)) {
            $before = $BeforeHashes[$file.FullName]
            if ($before.sha256 -ne (Get-FileSha256 $file.FullName)) {
                return $file.FullName
            }
        }
        else {
            return $file.FullName
        }
    }
    return $files[0].FullName
}

function ConvertTo-JsonString {
    param([AllowEmptyString()][string]$Text)
    $builder = New-Object System.Text.StringBuilder
    [void]$builder.Append('"')
    foreach ($char in $Text.ToCharArray()) {
        $code = [int]$char
        switch ($code) {
            8 { [void]$builder.Append('\b') }
            9 { [void]$builder.Append('\t') }
            10 { [void]$builder.Append('\n') }
            12 { [void]$builder.Append('\f') }
            13 { [void]$builder.Append('\r') }
            34 { [void]$builder.Append('\"') }
            92 { [void]$builder.Append('\\') }
            default {
                if ($code -lt 32) {
                    [void]$builder.Append(('\u{0:x4}' -f $code))
                }
                else {
                    [void]$builder.Append($char)
                }
            }
        }
    }
    [void]$builder.Append('"')
    return $builder.ToString()
}

function ConvertTo-StableJson {
    param(
        [AllowNull()][object]$Value,
        [int]$Level = 0
    )
    $indent = ' ' * ($Level * 2)
    $childIndent = ' ' * (($Level + 1) * 2)
    if ($null -eq $Value) {
        return 'null'
    }
    if ($Value -is [bool]) {
        if ($Value) { return 'true' }
        return 'false'
    }
    if ($Value -is [string]) {
        return (ConvertTo-JsonString $Value)
    }
    if ($Value -is [char]) {
        return (ConvertTo-JsonString ([string]$Value))
    }
    if ($Value -is [int] -or $Value -is [long] -or $Value -is [int16] -or $Value -is [int32] -or
        $Value -is [int64] -or $Value -is [byte] -or $Value -is [uint16] -or $Value -is [uint32] -or $Value -is [uint64]) {
        return [System.Convert]::ToString($Value, [System.Globalization.CultureInfo]::InvariantCulture)
    }
    if ($Value -is [double] -or $Value -is [single] -or $Value -is [decimal]) {
        $number = [double]$Value
        if ([double]::IsNaN($number) -or [double]::IsInfinity($number)) {
            return 'null'
        }
        return $number.ToString('0.######', [System.Globalization.CultureInfo]::InvariantCulture)
    }
    if ($Value -is [System.Collections.IDictionary]) {
        if ($Value.Keys.Count -eq 0) {
            return '{}'
        }
        $parts = @()
        foreach ($key in $Value.Keys) {
            $parts += ($childIndent + (ConvertTo-JsonString ([string]$key)) + ': ' + (ConvertTo-StableJson $Value[$key] ($Level + 1)))
        }
        return ("{`n" + ($parts -join ",`n") + "`n" + $indent + "}")
    }
    if ($Value -is [System.Collections.IEnumerable]) {
        $items = @($Value)
        if ($items.Count -eq 0) {
            return '[]'
        }
        $parts = @()
        foreach ($item in $items) {
            $parts += ($childIndent + (ConvertTo-StableJson $item ($Level + 1)))
        }
        return ("[`n" + ($parts -join ",`n") + "`n" + $indent + "]")
    }
    return (ConvertTo-JsonString ([string]$Value))
}

function Get-ObjectValue {
    param(
        [AllowNull()][object]$Object,
        [Parameter(Mandatory = $true)][string]$Path
    )
    $current = $Object
    foreach ($part in $Path.Split('.')) {
        if ($null -eq $current) {
            return $null
        }
        if ($current -is [System.Collections.IDictionary]) {
            if (-not $current.Contains($part)) {
                return $null
            }
            $current = $current[$part]
        }
        else {
            $property = $current.PSObject.Properties[$part]
            if ($null -eq $property) {
                return $null
            }
            $current = $property.Value
        }
    }
    return $current
}

function New-MetricDelta {
    param(
        [AllowNull()][object]$Baseline,
        [AllowNull()][object]$Current
    )
    $delta = $null
    $percent = $null
    if ($null -ne $Baseline -and $null -ne $Current) {
        $delta = [double]$Current - [double]$Baseline
        if ([double]$Baseline -ne 0) {
            $percent = ($delta / [double]$Baseline) * 100.0
        }
    }
    return [ordered]@{
        baseline = $Baseline
        current  = $Current
        delta    = $delta
        percent  = $percent
    }
}

function Get-BaselineComparison {
    param(
        [Parameter(Mandatory = $true)]$Report,
        [Parameter(Mandatory = $true)]$Base
    )
    $comparison = [ordered]@{
        path       = $script:BaselinePath
        schema_version = (Get-ObjectValue $Base 'schema_version')
        deltas     = [ordered]@{
            wall_seconds = (New-MetricDelta (Get-ObjectValue $Base 'run.wall_seconds') (Get-ObjectValue $Report 'run.wall_seconds'))
            compile = [ordered]@{
                listed_queued        = (New-MetricDelta (Get-ObjectValue $Base 'logs.play_log.pipeline.listed.queued') (Get-ObjectValue $Report 'logs.play_log.pipeline.listed.queued'))
                render_phases_ms     = (New-MetricDelta (Get-ObjectValue $Base 'logs.play_log.pipeline.render_phases.ms') (Get-ObjectValue $Report 'logs.play_log.pipeline.render_phases.ms'))
                made                 = (New-MetricDelta (Get-ObjectValue $Base 'logs.play_log.pipeline.input_released.made') (Get-ObjectValue $Report 'logs.play_log.pipeline.input_released.made'))
                loaded_with_blob     = (New-MetricDelta (Get-ObjectValue $Base 'logs.play_log.pipeline.input_released.loaded_with_blob') (Get-ObjectValue $Report 'logs.play_log.pipeline.input_released.loaded_with_blob'))
                created_without_blob = (New-MetricDelta (Get-ObjectValue $Base 'logs.play_log.pipeline.input_released.created_without_blob') (Get-ObjectValue $Report 'logs.play_log.pipeline.input_released.created_without_blob'))
                blob_create_without_ms = (New-MetricDelta (Get-ObjectValue $Base 'logs.play_log.pipeline.blobs.create_without.ms') (Get-ObjectValue $Report 'logs.play_log.pipeline.blobs.create_without.ms'))
            }
            cache = [ordered]@{
                files          = (New-MetricDelta (Get-ObjectValue $Base 'cache.after.files') (Get-ObjectValue $Report 'cache.after.files'))
                bytes          = (New-MetricDelta (Get-ObjectValue $Base 'cache.after.bytes') (Get-ObjectValue $Report 'cache.after.bytes'))
                pipeline_files = (New-MetricDelta (Get-ObjectValue $Base 'cache.after.pipeline.files') (Get-ObjectValue $Report 'cache.after.pipeline.files'))
                pipeline_bytes = (New-MetricDelta (Get-ObjectValue $Base 'cache.after.pipeline.bytes') (Get-ObjectValue $Report 'cache.after.pipeline.bytes'))
            }
            crash_status = [ordered]@{
                baseline = (Get-ObjectValue $Base 'crash.status')
                current  = (Get-ObjectValue $Report 'crash.status')
                changed  = ((Get-ObjectValue $Base 'crash.status') -ne (Get-ObjectValue $Report 'crash.status'))
            }
        }
    }
    return $comparison
}

function Format-Number {
    param([AllowNull()][object]$Value)
    if ($null -eq $Value) {
        return 'n/a'
    }
    if ($Value -is [bool]) {
        if ($Value) { return 'yes' }
        return 'no'
    }
    if ($Value -is [double] -or $Value -is [single] -or $Value -is [decimal]) {
        return ([double]$Value).ToString('0.###', [System.Globalization.CultureInfo]::InvariantCulture)
    }
    return [string]$Value
}

function Format-Bytes {
    param([AllowNull()][object]$Value)
    if ($null -eq $Value) {
        return 'n/a'
    }
    $bytes = [double]$Value
    if ($bytes -ge 1073741824) {
        return (($bytes / 1073741824).ToString('0.00', [System.Globalization.CultureInfo]::InvariantCulture) + ' GiB')
    }
    if ($bytes -ge 1048576) {
        return (($bytes / 1048576).ToString('0.0', [System.Globalization.CultureInfo]::InvariantCulture) + ' MiB')
    }
    if ($bytes -ge 1024) {
        return (($bytes / 1024).ToString('0.0', [System.Globalization.CultureInfo]::InvariantCulture) + ' KiB')
    }
    return ([string][long]$bytes + ' B')
}

function Format-DeltaLine {
    param(
        [Parameter(Mandatory = $true)]$Delta,
        [switch]$Bytes
    )
    if ($null -eq $Delta.baseline -or $null -eq $Delta.current) {
        return 'n/a'
    }
    $sign = ''
    if ($Delta.delta -ge 0) {
        $sign = '+'
    }
    if ($Bytes) {
        $text = '{0} -> {1} ({2}{3})' -f (Format-Bytes $Delta.baseline), (Format-Bytes $Delta.current), $sign, (Format-Bytes $Delta.delta)
    }
    else {
        $text = '{0} -> {1} ({2}{3})' -f (Format-Number $Delta.baseline), (Format-Number $Delta.current), $sign, (Format-Number $Delta.delta)
    }
    if ($null -ne $Delta.percent) {
        $percentSign = ''
        if ($Delta.percent -ge 0) {
            $percentSign = '+'
        }
        $text += ' ' + $percentSign + (Format-Number $Delta.percent) + '%'
    }
    return $text
}

function Write-MarkdownSummary {
    param(
        [Parameter(Mandatory = $true)]$Report,
        [Parameter(Mandatory = $true)][string]$Path
    )
    $builder = New-Object System.Text.StringBuilder
    $append = { param($text) [void]$builder.AppendLine([string]$text) }

    & $append ('# larp benchmark: {0}' -f $Report.run.label)
    & $append ''
    & $append ('- Run id: {0}' -f $Report.run.id)
    & $append ('- Generated: {0}' -f $Report.generated_at)
    & $append ('- Mode: {0}' -f $(if ($Report.dry_run) { 'dry run (synthetic logs, title not launched)' } else { 'real run' }))
    & $append ('- Profile: {0}' -f $Report.run.profile)
    & $append ('- Requested window: {0} s' -f $Report.run.seconds_requested)
    & $append ('- Wall time: {0} s' -f (Format-Number $Report.run.wall_seconds))
    & $append ('- Exit code: {0}' -f (Format-Number $Report.run.exit_code))
    & $append ('- Timed out: {0}; stopped by harness: {1}' -f (Format-Number $Report.run.timed_out), (Format-Number $Report.run.stopped_by_harness))
    & $append ('- Phase: **{0}** ({1})' -f $Report.run.phase, $Report.run.phase_reason)
    & $append ('- Build: {0}' -f $(if ($Report.logs.play_log.build.found) { '{0} ({1})' -f $Report.logs.play_log.build.label, $Report.logs.play_log.build.hash } else { 'not logged' }))
    & $append ('- Console: {0}' -f $(if ($Report.logs.play_log.console.found) { $Report.logs.play_log.console.value } else { 'not logged' }))
    & $append ''

    if ($Report.run.phase -eq 'startup') {
        & $append '> **Warning: this run did not reach a playable frame.** The window ended during startup/compilation, so wall time and cache/pipeline counts are not playable-state performance. Do not compare them with a run that reached gameplay.'
        & $append ''
    }
    elseif ($Report.run.phase -eq 'unknown') {
        & $append '> **Note: the run phase could not be classified.** The first-frame and input-released markers were missing, so this run may or may not have reached gameplay. Treat its wall time and cache/pipeline counts as unclassified.'
        & $append ''
    }

    & $append '## Performance evidence'
    & $append ''
    if ($null -ne $Report.performance_evidence) {
        $evidence = $Report.performance_evidence
        & $append ('Captured: **{0}**; missing: {1}; needs a PR: {2}; needs hardware: {3} (of {4} PRs).' -f
            $evidence.summary.captured, $evidence.summary.missing, $evidence.summary.needs_pr,
            $evidence.summary.needs_hardware, $evidence.summary.total)
        & $append ''
        & $append '| PR | Evidence | Status | Reason |'
        & $append '|---|---|---|---|'
        foreach ($entry in @($evidence.matrix)) {
            $reason = ([string]$entry.reason) -replace '\|', '\|'
            & $append ('| #{0} | {1} | `{2}` | {3} |' -f $entry.pr, $entry.evidence, $entry.status, $reason)
        }
        & $append ''
        & $append '`captured` means the relevant log line or report value was found. `missing` means it was absent (often because release builds log at info level). `needs-pr` means the feature is not merged yet. `needs-hardware` means the harness cannot validate it without the title on real hardware.'
    }
    else {
        & $append 'No evidence matrix was generated.'
    }
    & $append ''

    & $append '## Frame samples'
    & $append ''
    $frames = $Report.logs.play_log.frames
    & $append ('{0} frame-report sample(s). Each line covers about 5 seconds of play and aggregates every second since the previous line; p95/p99 are **sample-based**, not per-frame percentiles.' -f (Format-Number $frames.count))
    & $append ''
    if ($frames.count -gt 0) {
        & $append '| FPS | ms/frame | draws/frame | making | dropped/frame | card busy % |'
        & $append '|---|---|---|---|---|---|'
        foreach ($sample in @($frames.samples)) {
            & $append ('| {0} | {1} | {2} | {3} | {4} | {5} |' -f
                (Format-Number $sample.fps), (Format-Number $sample.ms), (Format-Number $sample.draws),
                (Format-Number $sample.making), (Format-Number $sample.dropped), (Format-Number $sample.busy))
        }
        & $append ''
        & $append ('- FPS: min {0}, max {1}, mean {2}, p95 {3}, p99 {4}' -f
            (Format-Number $frames.fps.min), (Format-Number $frames.fps.max), (Format-Number $frames.fps.mean),
            (Format-Number $frames.fps.p95), (Format-Number $frames.fps.p99))
        & $append ('- ms/frame: min {0}, max {1}, mean {2}, p95 {3}, p99 {4}' -f
            (Format-Number $frames.ms.min), (Format-Number $frames.ms.max), (Format-Number $frames.ms.mean),
            (Format-Number $frames.ms.p95), (Format-Number $frames.ms.p99))
        & $append ('- Dropped/frame: max {0}; pipelines being made: max {1}' -f
            (Format-Number $frames.dropped.max), (Format-Number $frames.making.max))
    }
    else {
        & $append 'No frame-report line was logged.'
    }
    & $append ''

    & $append '## Pipeline waits in play'
    & $append ''
    $waits = $Report.logs.play_log.pipeline_waits
    & $append ('- Samples: {0}; total: {1} ms; longest: {2} ms' -f
        (Format-Number $waits.count), (Format-Number $waits.total_ms), (Format-Number $waits.longest_ms))
    & $append ('- Draw/dispatch waits: {0}; total {1} ms; longest {2} ms' -f
        (Format-Number $waits.draw_waits.count), (Format-Number $waits.draw_waits.total_ms), (Format-Number $waits.draw_waits.longest_ms))
    & $append ('- Title-thread episodes: {0}; total {1} ms; longest {2} s' -f
        (Format-Number $waits.title_waits.count), (Format-Number $waits.title_waits.total_ms), (Format-Number $waits.title_waits.longest_s))
    if ($null -ne $waits.first_excerpt) {
        & $append ('- First: {0}' -f $waits.first_excerpt)
    }
    if ($null -ne $waits.last_excerpt -and $waits.last_excerpt -ne $waits.first_excerpt) {
        & $append ('- Last: {0}' -f $waits.last_excerpt)
    }
    & $append ''

    & $append '## Shader translation'
    & $append ''
    $translation = $Report.logs.play_log.translation
    & $append ('- Status: **{0}** ({1})' -f $translation.status, $translation.reason)
    & $append ('- Cache line: entries {0}; bytes {1}; capacity {2} MiB; unbounded {3}; hits {4}; misses {5}; evictions {6}; reloads {7}' -f
        (Format-Number $translation.cache.entries), (Format-Number $translation.cache.bytes),
        (Format-Number $translation.cache.capacity_mib), (Format-Number $translation.cache.unbounded),
        (Format-Number $translation.cache.hits), (Format-Number $translation.cache.misses),
        (Format-Number $translation.cache.evictions), (Format-Number $translation.cache.reloads))
    & $append ('- Report fields: entries {0}; MB {1}; capacity {2} MB; hits {3}; misses {4}; evictions {5}; reloads {6}' -f
        (Format-Number $translation.shader_cache.entries), (Format-Number $translation.shader_cache.mb),
        (Format-Number $translation.shader_cache.capacity_mb), (Format-Number $translation.shader_cache.hits),
        (Format-Number $translation.shader_cache.misses), (Format-Number $translation.shader_cache.evictions),
        (Format-Number $translation.shader_cache.reloads))
    & $append ('- Translating {0} s; waiting for translations {1} s' -f
        (Format-Number $translation.timing.translating_s), (Format-Number $translation.timing.waiting_for_translations_s))
    & $append ''

    & $append '## Memory'
    & $append ''
    $memory = $Report.logs.play_log.memory
    & $append ('- Process peaks over {0} line(s): private {1} MB; resident {2} MB' -f
        (Format-Number $memory.sample_count), (Format-Number $memory.max_private_mb), (Format-Number $memory.max_resident_mb))
    & $append ('- Commit-low events: {0}' -f (Format-Number $memory.commit_events.count))
    if ($null -ne $memory.commit_events.first_excerpt) {
        & $append ('- First commit-low: {0}' -f $memory.commit_events.first_excerpt)
    }
    & $append ('- Continuous commit headroom: **{0}** ({1})' -f $memory.continuous_commit_headroom.status, $memory.continuous_commit_headroom.reason)
    & $append ''

    & $append '## Threads'
    & $append ''
    $threads = $Report.logs.play_log.threads
    & $append ('- Host pipeline workers: {0} (held {1}; logical {2}; RAM {3})' -f
        (Format-Number $threads.workers.workers), (Format-Number $threads.workers.while_held),
        (Format-Number $threads.workers.logical), (Format-Number $threads.workers.ram_gib))
    & $append ('- Placement: found {0}; bound {1}; none {2}; title threads {3}; frame threads {4}; refused {5}' -f
        (Format-Number $threads.placement.found), (Format-Number $threads.placement.bound),
        (Format-Number $threads.placement.none), (Format-Number $threads.placement.title_threads),
        (Format-Number $threads.placement.frame_threads), (Format-Number $threads.placement.binds_refused))
    & $append ('- Bound mask: {0}; free mask: {1}' -f
        (Format-Number $threads.placement.bound_mask), (Format-Number $threads.placement.free_mask))
    & $append ('- LARP_CORES: {0}; LARP_BG_CORES: {1}; priority: {2}' -f
        (Format-Number $threads.placement.larp_cores), (Format-Number $threads.placement.larp_bg_cores),
        (Format-Number $threads.placement.priority))
    foreach ($reason in @($threads.placement.reasons)) {
        & $append ('- Placement note: {0}' -f $reason)
    }
    & $append ''

    & $append '## Driver cache'
    & $append ''
    $driverCache = $Report.logs.play_log.driver_cache
    & $append ('- Status: **{0}** ({1}); matching lines: {2}' -f
        $driverCache.status, $driverCache.reason, (Format-Number $driverCache.count))
    & $append ''

    & $append '## Context'
    & $append ''
    $adapter = $Report.context.adapter
    if ($adapter.found) {
        & $append ('- Adapter: {0} (vendor {1}, {2} MB VRAM)' -f (Format-Number $adapter.name), (Format-Number $adapter.vendor), (Format-Number $adapter.vram_mb))
    }
    else {
        & $append '- Adapter: not logged'
    }
    & $append ('- Build: {0}; console: {1}; phase: {2}' -f
        $(if ($Report.context.build.found) { '{0} ({1})' -f $Report.context.build.label, $Report.context.build.hash } else { 'not logged' }),
        $(if ($Report.context.console.found) { $Report.context.console.value } else { 'not logged' }),
        $Report.context.phase)
    & $append ('- Settings files: {0}; changed: {1}; cache: {2}' -f
        (Format-Number $Report.context.settings.files), (Format-Number $Report.context.settings.changed), $Report.context.cache.mode)
    & $append ''

    & $append '## Pipeline and shader metrics'
    & $append ''
    & $append '| Metric | Value |'
    & $append '|---|---|'
    & $append ('| Pipelines listed from earlier runs | {0} |' -f (Format-Number $Report.logs.play_log.pipeline.listed.queued))
    & $append ('| Queue walk time | {0} ms |' -f (Format-Number $Report.logs.play_log.pipeline.listed.ms))
    & $append ('| Render phases build wait | {0} ms |' -f (Format-Number $Report.logs.play_log.pipeline.render_phases.ms))
    & $append ('| Pipelines made before input | {0} |' -f (Format-Number $Report.logs.play_log.pipeline.input_released.made))
    & $append ('| Loaded with a cached blob | {0} |' -f (Format-Number $Report.logs.play_log.pipeline.input_released.loaded_with_blob))
    & $append ('| Created without a cached blob | {0} |' -f (Format-Number $Report.logs.play_log.pipeline.input_released.created_without_blob))
    & $append ('| Pipeline workers | {0} |' -f (Format-Number $Report.logs.play_log.pipeline.workers.workers))
    & $append ('| Shader cache hits | {0} |' -f (Format-Number $Report.logs.play_log.shaders.cache.hits))
    & $append ('| Shader cache misses | {0} |' -f (Format-Number $Report.logs.play_log.shaders.cache.misses))
    & $append ('| Shader replacements | {0} |' -f (Format-Number $Report.logs.play_log.shaders.replacements.replaced))
    & $append ('| Shader replacements refused | {0} |' -f (Format-Number $Report.logs.play_log.shaders.replacements.refused))
    & $append ('| Pipelines left out | {0} |' -f (Format-Number $Report.logs.play_log.pipeline.left_out.count))
    & $append ''
    & $append '## Cache'
    & $append ''
    & $append '| Metric | Before | After | Delta |'
    & $append '|---|---|---|---|'
    & $append ('| Cache files | {0} | {1} | {2} |' -f (Format-Number $Report.cache.before.files), (Format-Number $Report.cache.after.files), (Format-Number $Report.cache.delta.files))
    & $append ('| Cache size | {0} | {1} | {2} |' -f (Format-Bytes $Report.cache.before.bytes), (Format-Bytes $Report.cache.after.bytes), (Format-Bytes $Report.cache.delta.bytes))
    & $append ('| Pipeline files | {0} | {1} | {2} |' -f (Format-Number $Report.cache.before.pipeline.files), (Format-Number $Report.cache.after.pipeline.files), (Format-Number $Report.cache.delta.pipeline_files))
    & $append ('| Pipeline size | {0} | {1} | {2} |' -f (Format-Bytes $Report.cache.before.pipeline.bytes), (Format-Bytes $Report.cache.after.pipeline.bytes), (Format-Bytes $Report.cache.delta.pipeline_bytes))
    & $append ('| Pipeline cache mode | {0} | | |' -f $(if ($Report.dry_run) { 'synthetic (dry run)' } elseif ($Report.cold_cache) { 'cold (run-specific cache)' } else { 'warm (runtime cache)' }))
    & $append ''
    & $append '## Crash status'
    & $append ''
    & $append ('- Status: **{0}**' -f $Report.crash.status)
    & $append ('- Process exit code: {0}' -f (Format-Number $Report.run.exit_code))
    & $append ('- Title exit code from logs: {0}' -f (Format-Number $Report.logs.play_log.exit.title_exit_code))
    & $append ('- Device removals logged: {0}' -f (Format-Number $Report.logs.play_log.issues.device_removals.count))
    & $append ('- Stalls logged: {0}' -f (Format-Number $Report.logs.play_log.issues.stalls.count))
    & $append ('- Crash log entries: {0}; changed during run: {1}' -f (Format-Number $Report.logs.crashes_log.entries), (Format-Number $Report.logs.crashes_log.changed_during_run))
    if (-not [string]::IsNullOrEmpty($Report.crash.reason)) {
        & $append ('- Reason: {0}' -f $Report.crash.reason)
    }
    & $append ''
    & $append '## Settings hashes'
    & $append ''
    & $append '| File | Before | After | Changed |'
    & $append '|---|---|---|---|'
    foreach ($file in @($Report.settings.files)) {
        & $append ('| {0} | {1} | {2} | {3} |' -f $file.path, $(if ($file.sha256_before) { $file.sha256_before.Substring(0, 12) } else { 'absent' }), $(if ($file.sha256_after) { $file.sha256_after.Substring(0, 12) } else { 'absent' }), (Format-Number $file.changed))
    }
    & $append ''

    if ($null -ne $Report.baseline) {
        & $append '## Baseline delta'
        & $append ''
        & $append ('Baseline: `{0}`' -f [System.IO.Path]::GetFileName($Report.baseline.path))
        & $append ''
        & $append '| Metric | Baseline -> current (delta) |'
        & $append '|---|---|'
        & $append ('| Wall time | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.wall_seconds))
        & $append ('| Pipelines listed | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.compile.listed_queued))
        & $append ('| Render phases wait | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.compile.render_phases_ms))
        & $append ('| Pipelines made | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.compile.made))
        & $append ('| Loaded with blob | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.compile.loaded_with_blob))
        & $append ('| Created without blob | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.compile.created_without_blob))
        & $append ('| Blob create-without time | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.compile.blob_create_without_ms))
        & $append ('| Cache size | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.cache.bytes -Bytes))
        & $append ('| Cache files | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.cache.files))
        & $append ('| Pipeline size | {0} |' -f (Format-DeltaLine $Report.baseline.deltas.cache.pipeline_bytes -Bytes))
        & $append ('| Crash status | {0} -> {1} |' -f $Report.baseline.deltas.crash_status.baseline, $Report.baseline.deltas.crash_status.current)
        & $append ''
    }

    & $append '## Absent metrics'
    & $append ''
    if (@($Report.missing).Count -eq 0) {
        & $append 'None. Every metric below was found in the logs.'
    }
    else {
        foreach ($missing in @($Report.missing)) {
            & $append ('- {0}' -f $missing)
        }
    }
    & $append ''

    & $append '## Log excerpts'
    & $append ''
    $excerpts = @()
    if ($null -ne $Report.logs.play_log.issues.stalls.first_excerpt) { $excerpts += ('Stall: ' + $Report.logs.play_log.issues.stalls.first_excerpt) }
    if ($null -ne $Report.logs.play_log.issues.device_removals.first_excerpt) { $excerpts += ('Device removal: ' + $Report.logs.play_log.issues.device_removals.first_excerpt) }
    if ($null -ne $Report.logs.play_log.issues.errors.first_excerpt) { $excerpts += ('Error: ' + $Report.logs.play_log.issues.errors.first_excerpt) }
    if ($null -ne $Report.logs.play_log.shaders.replacement_refused.first_excerpt) { $excerpts += ('Shader replacement refused: ' + $Report.logs.play_log.shaders.replacement_refused.first_excerpt) }
    if ($null -ne $Report.logs.crashes_log.excerpt) {
        if ($Report.logs.crashes_log.changed_during_run) {
            $excerpts += ('Crash log: ' + $Report.logs.crashes_log.excerpt)
        }
        else {
            $excerpts += ('Crash log (previous entry, not from this run): ' + $Report.logs.crashes_log.excerpt)
        }
    }
    if ($excerpts.Count -eq 0) {
        & $append 'No warning, error, stall, device-removal, or crash excerpt was logged.'
    }
    else {
        foreach ($excerpt in $excerpts) {
            & $append ('- {0}' -f $excerpt)
        }
    }
    & $append ''
    & $append 'Paths and usernames in excerpts are redacted. The JSON report keeps local paths for reruns; do not publish it without checking them.'
    & $append ''

    Write-TextFile -Path $Path -Text $builder.ToString()
}

function Initialize-DryRunFixtures {
    param(
        [Parameter(Mandatory = $true)][string]$CacheDir,
        [Parameter(Mandatory = $true)][string]$DataDir
    )
    New-Directory (Join-Path $CacheDir 'shaders')
    New-Directory (Join-Path $CacheDir 'pipelines\blobs-windows-v1-dryrun')
    Write-TextFile -Path (Join-Path $CacheDir 'shaders\sample-shader.bin') -Text 'dry-run shader cache entry'
    Write-TextFile -Path (Join-Path $CacheDir 'pipelines\created-pipelines.bin') -Text 'dry-run pipeline list'
    Write-TextFile -Path (Join-Path $CacheDir 'pipelines\blobs-windows-v1-dryrun\blob-1.bin') -Text 'dry-run blob 1'
    New-Directory (Join-Path (Join-Path $DataDir '7952987A') 'storage')
    Write-TextFile -Path (Join-Path $DataDir '7952987A\settings.ini') -Text "[layer]`nkeep_graphics_pipelines = off`n"
    $oldCrash = Join-Path $DataDir '7952987A\crashes.log'
    Write-TextFile -Path $oldCrash -Text "unix time 1700000000, process 1234`nlarp: unhandled exception 0x80000003 at larp-image-b99f876b74d4a77f.dll+0x3e42541`n  title said: previous dry-run fixture`n"
    try {
        (Get-Item -LiteralPath $oldCrash -Force).LastWriteTimeUtc = [datetime]'2020-01-01T00:00:00Z'
    }
    catch {
    }
}

function Complete-DryRunFixtures {
    param([Parameter(Mandatory = $true)][string]$CacheDir)
    Write-TextFile -Path (Join-Path $CacheDir 'pipelines\created-shaders.bin') -Text 'dry-run shader list written after the run'
    Write-TextFile -Path (Join-Path $CacheDir 'pipelines\blobs-windows-v1-dryrun\blob-2.bin') -Text 'dry-run blob 2 written after the run'
}

function Invoke-DryRun {
    param(
        [Parameter(Mandatory = $true)][string]$LogPath,
        [Parameter(Mandatory = $true)][string]$CacheDir,
        [Parameter(Mandatory = $true)][string]$Profile,
        [Parameter(Mandatory = $true)][string]$GameDir,
        [Parameter(Mandatory = $true)][string]$GameExe,
        [Parameter(Mandatory = $true)][string]$LarpExe,
        [Parameter(Mandatory = $true)][string]$DataDir,
        [AllowNull()][string]$PipelineCacheDir,
        [ValidateSet('default', 'startup-stopped', 'playable-first-frame', 'clean-no-markers', 'driver-cache')]
        [string]$Scenario = 'default'
    )
    $defaultLines = @(
        'build          LARP dry-run (b99f876b74d4a77f)',
        'mapped at      0x7ff600000000 (preferred 0x140000000)',
        'title          7952987A, storage C:\Users\BenchUser\Larp\data\7952987A\storage (0 MB)',
        'console        Series X',
        '2026-12-06T12:00:00.000000Z  INFO larp_gpu::pipeline::make: pipelines: those of the title''s creations in earlier runs are queued listed=58003 queued=57000 quad_mask_variants=1200 without_a_stored_shader=1003 ms=120',
        '2026-12-06T12:00:00.100000Z  INFO larp_gpu::pipeline::make: host pipeline workers: started workers=24 while_held=24 logical=32 ram_gib=Some(64)',
        '2026-12-06T12:00:00.200000Z  INFO larp_gpu::host: host device: selected high-performance adapter adapter=NVIDIA GeForce RTX 4090 vendor=0x10de vram_mb=24564',
        '2026-12-06T12:00:00.300000Z  INFO larp_hle::modules::placement: thread placement: a console processor is a host core; console processors 0 to 7 are the host''s processors 0,1,2,3,4,5,6,7',
        '2026-12-06T12:00:00.400000Z  INFO larp_hle::modules::placement: thread placement: the title''s threads and the layer''s frame threads are bound to the host''s better cores as each starts; every other thread (pipeline compiles, the layer''s writers, storage and XMA, the host libraries'' threads) runs on all of the process''s processors bound=0,1,2,3 free=0,1,2,3,4,5,6,7',
        '2026-12-06T12:00:20.000000Z  INFO larp_gpu::pipeline::make: pipelines: the title''s render phases are built, it was held until every queued pipeline was made queued_at_its_start=0 ms=23',
        '2026-12-06T12:00:25.000000Z  INFO larp_gpu::pipeline::make: pipelines: every queued one is made, the title gets its input made=58003 resident_graphics=0 loaded_with_blob=57000 skipped_with_blob=0 created_without_blob=1003',
        '2026-12-06T12:00:25.100000Z DEBUG larp_gpu::queue: present: draws and dispatches since the last line, and those run on the host frame=256 draws=10 drawn=10 dispatches=5 dispatched=5',
        '2026-12-06T12:00:26.000000Z DEBUG larp_gpu::queue: shaders: from the cache and translated so far hits=120000 misses=500',
        '2026-12-06T12:00:26.100000Z DEBUG larp_gpu::shader_replace: shader replacements since the start: programs replaced, of which without a translation, files refused, files for programs that do not translate replaced=7 without_translation=0 refused=1 untranslated=0',
        '2026-12-06T12:00:26.200000Z  WARN larp_gpu::shader_replace: shader replacement refused: file=C:\Users\BenchUser\Larp Folder\shader-replace\bad.shader; the translation is used',
        '2026-12-06T12:00:30.000000Z  INFO larp_gpu::host: 61.0 fps, 16.4 ms/frame (0.2 ms preparing: copies 0.1 ms 12.3 MB; 15.0 ms on the GPU; 0.0 ms copying back 0.0 MB), 11 draws/frame; dropped per frame: 0 without a host pipeline (89338 being made), 0 indirect executions; the card about 12% busy',
        '2026-12-06T12:00:35.000000Z  INFO larp_gpu::host: 59.0 fps, 16.9 ms/frame (0.3 ms preparing: copies 0.2 ms 12.0 MB; 15.5 ms on the GPU; 0.1 ms copying back 0.1 MB), 10 draws/frame; dropped per frame: 1 without a host pipeline (2 being made), 3 indirect executions; the card about 98% busy',
        '2026-12-06T12:00:40.000000Z  INFO larp_gpu::host: 60.0 fps, 16.6 ms/frame (0.2 ms preparing: copies 0.1 ms 11.8 MB; 15.2 ms on the GPU; 0.1 ms copying back 0.1 MB), 11 draws/frame; dropped per frame: 0 without a host pipeline (0 being made), 0 indirect executions; the card about 75% busy',
        '2026-12-06T12:00:45.000000Z  INFO larp_gpu::host: 58.0 fps, 17.2 ms/frame (0.4 ms preparing: copies 0.3 ms 13.0 MB; 15.8 ms on the GPU; 0.1 ms copying back 0.1 MB), 9 draws/frame; dropped per frame: 2 without a host pipeline (4 being made), 1 indirect executions; the card about 99% busy',
        '2026-12-06T12:00:50.000000Z  INFO larp_gpu::host: 62.0 fps, 16.1 ms/frame (0.2 ms preparing: copies 0.1 ms 11.5 MB; 15.0 ms on the GPU; 0.0 ms copying back 0.0 MB), 11 draws/frame; dropped per frame: 0 without a host pipeline (0 being made), 0 indirect executions; the card about 40% busy',
        '2026-12-06T12:01:00.000000Z  INFO larp_gpu::pipeline::make: pipeline: a draw or dispatch waited for its pipeline in play ms=731 made_by_this_thread=false compute=false lasting=true shaders=? nth=1 frame=400 pso=abc123 quad=false base_pso=None created_in_play=12 created_in_play_from_blob=10 from_blob_driver_ms=120.5 from_blob_longest_ms=80.0 created_in_play_compiled=2 compiled_driver_ms=610.0 compiled_longest_ms=450.0 blocked_ms_total=731.000',
        '2026-12-06T12:01:05.000000Z  INFO larp_gpu::pipeline::make: pipeline: a draw or dispatch waited for its pipeline in play ms=1200 made_by_this_thread=true compute=false lasting=false shaders=? nth=2 frame=401 pso=def456 quad=true base_pso=abc123 created_in_play=14 created_in_play_from_blob=10 from_blob_driver_ms=120.5 from_blob_longest_ms=80.0 created_in_play_compiled=4 compiled_driver_ms=1810.0 compiled_longest_ms=1200.0 blocked_ms_total=1931.000',
        '2026-12-06T12:01:06.000000Z DEBUG larp_gpu::pipeline::make: pipelines: title threads waited for pipelines being made frames_begun_meanwhile=2 first_frame=100 s=3.5 pipelines_made_meanwhile=40 made_by_title_threads=1 created_in_play=40 created_in_play_from_blob=30 from_blob_driver_ms=300.0 from_blob_longest_ms=120.0 created_in_play_compiled=10 compiled_driver_ms=2400.0 compiled_longest_ms=900.0 blocked_ms_total=3500.000 waits=4 longest_s=1.8 still_being_made=0',
        '2026-12-06T12:01:10.000000Z  INFO larp_gpu::shadow: memory: process 2048 MB private and resident; host copies of title memory 100 alive 40 MB; placed textures kept 20; snapshot buffers kept 10 MB; submissions started and not finished 0; objects waiting for one to finish 0',
        '2026-12-06T12:01:15.000000Z  WARN larp_gpu::pipeline::make: pipelines: Windows commit headroom fell below 4 GiB; pausing drawn-pipeline and quad mask variant retention to avoid OOM used_mib=56000 limit_mib=65000 headroom_mib=3500 floor_mib=4096',
        '2026-12-06T12:01:20.000000Z  WARN larp_gpu::pipeline::make: resident graphics pipelines: Windows commit headroom is low. Close other apps, check the Windows page file, or disable pipeline retention and restart. phase=play used_mib=56000 limit_mib=65000 headroom_mib=3500 warning_below_mib=4096',
        '2026-12-06T12:01:30.000000Z  INFO larp_gpu::shadow: memory: process 3072 MB private and resident; host copies of title memory 120 alive 50 MB; placed textures kept 30; snapshot buffers kept 12 MB; submissions started and not finished 0; objects waiting for one to finish 0',
        '2026-12-06T12:01:31.000000Z DEBUG larp_gpu::pipeline::make: host pipelines: all made made=58003 loaded=57000 made_by_title_threads=1 created_in_play=54 created_in_play_from_blob=40 from_blob_driver_ms=420.5 from_blob_longest_ms=120.0 created_in_play_compiled=14 compiled_driver_ms=4810.0 compiled_longest_ms=1200.0 blocked_ms_total=5431.000 kept_for_draws=10 kept_compute=2 released_unasked=0 not_made_blob_on_disk=0 lasting_waits_kept=0 lasting_waits_lost=0 lasting_wait_ms=0 created_graphics=12 created_compute=2 short_wait_episodes=0 short_wait_episode_ms=0 watchdog_feeds=0 resident_gb=3.0 workers_waiting_s=0 workers_making_s=0 translating_s=12 waiting_for_translations_s=4 shader_cache_entries=1500 shader_cache_mb=100 shader_cache_capacity_mb=512 shader_cache_unbounded=false shader_cache_hits=120000 shader_cache_misses=500 shader_cache_evictions=3 shader_cache_reloads=1',
        '2026-12-06T12:01:31.100000Z DEBUG larp_gpu::shader_cache: shader translation cache entries=1500 bytes=104857600 capacity_mib=512 unbounded=false hits=120000 misses=500 evictions=3 reloads=1',
        '2026-12-06T12:01:32.000000Z DEBUG larp_hle::modules::placement: thread placement: bound to the better cores so far: 12 title threads, 2 of the layer''s frame threads; 0 binds refused',
        '2026-12-06T12:03:20.000000Z DEBUG larp_gpu::pipeline::blobs: pipeline blobs since the start: pipelines created with their blob and made without one at=200 loaded_with_blob=57000 made_without=1003 no_entry=900 damaged=3 refused=100 with E_INVALIDARG written=57000 written_mb=4096.0 write_failed=0 no_blob_from_host=0 queue_now=0 queue_peak=64 writes="57000 in 120000.0 ms, longest 250.0 ms" get_cached_blob="57000 in 60000.0 ms, longest 100.0 ms" reads="57000 in 30000.0 ms, longest 80.0 ms" create_with_blob="compute 100 in 200.0 ms, longest 10.0 ms; graphics 56000 in 90000.0 ms, longest 200.0 ms; mesh 900 in 1000.0 ms, longest 5.0 ms" create_without="compute 3 in 4.0 ms, longest 2.0 ms; graphics 1000 in 5000.0 ms, longest 30.0 ms; mesh 0 in 0.0 ms, longest 0.0 ms" blob_mb="compute 1.0; graphics 4000.0; mesh 95.0"',
        '2026-12-06T12:03:20.100000Z  INFO larp_gpu::pipeline::make: pipeline: left out pipeline=example reason="named in LARP_LEAVE_OUT"',
        '2026-12-06T12:03:20.200000Z  INFO larp_hle::modules::kernel: title: exits code=0 from=example',
        'title exited with 0'
    )
    $lines = $defaultLines
    $wallSeconds = 42.5
    $exitCode = [long]0
    $timedOut = $false
    $stopped = $false
    $stopMethod = $null
    switch ($Scenario) {
        'driver-cache' {
            $lines = $defaultLines + @(
                '2026-12-06T12:03:21.000000Z  INFO larp_gpu::pipeline::driver_cache: driver cache: entries=10 hits=5 misses=1 precompile=1',
                '2026-12-06T12:03:21.100000Z  INFO larp_gpu::pipeline::driver_cache: driver-cache LARP_PSO_PRECOMPILE=1 reused=10'
            )
        }
        'startup-stopped' {
            $lines = @(
                'build          LARP dry-run (b99f876b74d4a77f)',
                'mapped at      0x7ff600000000 (preferred 0x140000000)',
                'title          7952987A, storage C:\Users\BenchUser\Larp\data\7952987A\storage (0 MB)',
                'console        Series X',
                '2026-12-06T12:00:00.000000Z  INFO larp_gpu::pipeline::make: pipelines: those of the title''s creations in earlier runs are queued listed=58003 queued=57000 quad_mask_variants=1200 without_a_stored_shader=1003 ms=120',
                '2026-12-06T12:00:00.100000Z  INFO larp_gpu::pipeline::make: host pipeline workers: started workers=24 while_held=24 logical=32 ram_gib=Some(64)',
                '2026-12-06T12:01:20.000000Z  INFO larp_gpu::pipeline::make: pipelines: the title''s render phases are built, it was held until every queued pipeline was made queued_at_its_start=0 ms=23',
                '2026-12-06T12:01:25.000000Z DEBUG larp_gpu::queue: shaders: from the cache and translated so far hits=120000 misses=500',
                '2026-12-06T12:01:25.100000Z DEBUG larp_gpu::shader_replace: shader replacements since the start: programs replaced, of which without a translation, files refused, files for programs that do not translate replaced=7 without_translation=0 refused=1 untranslated=0'
            )
            $wallSeconds = 85.0
            $exitCode = [long]-1
            $timedOut = $true
            $stopped = $true
            $stopMethod = 'kill'
        }
        'playable-first-frame' {
            $lines = @(
                'build          LARP dry-run (b99f876b74d4a77f)',
                'mapped at      0x7ff600000000 (preferred 0x140000000)',
                'title          7952987A, storage C:\Users\BenchUser\Larp\data\7952987A\storage (0 MB)',
                'console        Series X',
                '2026-12-06T12:00:00.000000Z  INFO larp_gpu::pipeline::make: pipelines: those of the title''s creations in earlier runs are queued listed=58003 queued=57000 quad_mask_variants=1200 without_a_stored_shader=1003 ms=120',
                '2026-12-06T12:00:20.000000Z  INFO larp_gpu::pipeline::make: pipelines: the title''s render phases are built, it was held until every queued pipeline was made queued_at_its_start=0 ms=23',
                '2026-12-06T12:00:25.000000Z  INFO larp_gpu::queue: first frame presented after pipeline compilation',
                '2026-12-06T12:03:20.200000Z  INFO larp_hle::modules::kernel: title: exits code=0 from=example',
                'title exited with 0'
            )
        }
        'clean-no-markers' {
            $lines = @(
                'build          LARP dry-run (b99f876b74d4a77f)',
                'mapped at      0x7ff600000000 (preferred 0x140000000)',
                'title          7952987A, storage C:\Users\BenchUser\Larp\data\7952987A\storage (0 MB)',
                'console        Series X',
                '2026-12-06T12:00:05.000000Z  INFO larp_hle::modules::kernel: title: exits code=0 from=example',
                'title exited with 0'
            )
            $wallSeconds = 5.0
        }
    }
    Write-TextFile -Path $LogPath -Text (($lines -join "`n") + "`n")
    Complete-DryRunFixtures -CacheDir $CacheDir
    return [ordered]@{
        wall_seconds      = $wallSeconds
        exit_code         = $exitCode
        timed_out         = $timedOut
        stopped_by_harness = $stopped
        stop_method       = $stopMethod
        launched          = $false
        command           = @($LarpExe, 'run', $GameExe, '--execute', '--console', $Profile)
        environment       = [ordered]@{
            LARP_GAME_DIR      = $GameDir
            LARP_CACHE_DIR     = $CacheDir
            LARP_DATA_DIR      = $DataDir
            LARP_DISPLAY_MODE  = 'windowed'
            LARP_LANGUAGE      = 'en'
            LARP_PERF_OVERLAY  = '1'
            LARP_PIPELINE_CACHE_DIR = $(if ([string]::IsNullOrEmpty($PipelineCacheDir)) { $null } else { $PipelineCacheDir })
            cleared_environment_variables = @()
        }
        stdout_bytes      = [long]0
        stderr_bytes      = [long]0
    }
}

function Invoke-LarpProcess {
    param(
        [Parameter(Mandatory = $true)][string]$LarpExe,
        [Parameter(Mandatory = $true)][string]$GameExe,
        [Parameter(Mandatory = $true)][string]$Profile,
        [Parameter(Mandatory = $true)][int]$Seconds,
        [Parameter(Mandatory = $true)][string]$GameDir,
        [Parameter(Mandatory = $true)][string]$RuntimeDir,
        [Parameter(Mandatory = $true)][string]$CacheDir,
        [Parameter(Mandatory = $true)][string]$DataDir,
        [Parameter(Mandatory = $true)][string]$LogPath,
        [AllowNull()][string]$PipelineCacheDir
    )
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $LarpExe
    $info.Arguments = 'run "' + $GameExe + '" --execute --console ' + $Profile
    $info.WorkingDirectory = $RuntimeDir
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $info.StandardErrorEncoding = [System.Text.Encoding]::UTF8

    $cleared = @()
    foreach ($key in @($info.EnvironmentVariables.Keys)) {
        if ($key -like 'LARP_*' -or $key -eq 'RUST_LOG') {
            $cleared += $key
            $info.EnvironmentVariables.Remove($key)
        }
    }
    $info.EnvironmentVariables['LARP_GAME_DIR'] = $GameDir
    $info.EnvironmentVariables['LARP_CACHE_DIR'] = $CacheDir
    $info.EnvironmentVariables['LARP_DATA_DIR'] = $DataDir
    $info.EnvironmentVariables['LARP_DISPLAY_MODE'] = 'windowed'
    $info.EnvironmentVariables['LARP_LANGUAGE'] = 'en'
    $info.EnvironmentVariables['LARP_PERF_OVERLAY'] = '1'
    if (-not [string]::IsNullOrEmpty($PipelineCacheDir)) {
        $info.EnvironmentVariables['LARP_PIPELINE_CACHE_DIR'] = $PipelineCacheDir
    }

    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $info
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    $startedAt = [DateTimeOffset]::UtcNow
    $stdout = ''
    $stderr = ''
    $exitCode = $null
    $timedOut = $false
    $stopped = $false
    $stopMethod = $null
    try {
        [void]$process.Start()
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit($Seconds * 1000)) {
            $timedOut = $true
            $stopped = $true
            $closed = $false
            try {
                $closed = $process.CloseMainWindow()
            }
            catch {
                $closed = $false
            }
            if ($closed -and $process.WaitForExit(10000)) {
                $stopMethod = 'close-main-window'
            }
            else {
                try {
                    $process.Kill()
                }
                catch {
                }
                $stopMethod = 'kill'
                $process.WaitForExit()
            }
        }
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        $exitCode = [long]$process.ExitCode
    }
    finally {
        $stopwatch.Stop()
        try {
            if (-not $process.HasExited) {
                $process.Kill()
                $process.WaitForExit()
            }
        }
        catch {
        }
        $process.Dispose()
    }
    $endedAt = [DateTimeOffset]::UtcNow
    $cleared = @($cleared | Sort-Object)

    $capture = New-Object System.Text.StringBuilder
    [void]$capture.AppendLine('# larp benchmark capture')
    [void]$capture.AppendLine(('# command: {0}' -f ($info.FileName + ' ' + $info.Arguments)))
    [void]$capture.AppendLine('# stdout')
    [void]$capture.Append($stdout)
    if (-not $stdout.EndsWith("`n")) {
        [void]$capture.AppendLine()
    }
    [void]$capture.AppendLine('# stderr')
    [void]$capture.Append($stderr)
    if (-not $stderr.EndsWith("`n")) {
        [void]$capture.AppendLine()
    }
    Write-TextFile -Path $LogPath -Text $capture.ToString()

    return [ordered]@{
        wall_seconds      = [math]::Round($stopwatch.Elapsed.TotalSeconds, 3)
        exit_code         = $exitCode
        timed_out         = $timedOut
        stopped_by_harness = $stopped
        stop_method       = $stopMethod
        launched          = $true
        command           = @($LarpExe, 'run', $GameExe, '--execute', '--console', $Profile)
        environment       = [ordered]@{
            LARP_GAME_DIR      = $GameDir
            LARP_CACHE_DIR     = $CacheDir
            LARP_DATA_DIR      = $DataDir
            LARP_DISPLAY_MODE  = 'windowed'
            LARP_LANGUAGE      = 'en'
            LARP_PERF_OVERLAY  = '1'
            LARP_PIPELINE_CACHE_DIR = $(if ([string]::IsNullOrEmpty($PipelineCacheDir)) { $null } else { $PipelineCacheDir })
            cleared_environment_variables = $cleared
        }
        stdout_bytes      = [long][System.Text.Encoding]::UTF8.GetByteCount($stdout)
        stderr_bytes      = [long][System.Text.Encoding]::UTF8.GetByteCount($stderr)
        started_at        = $startedAt.ToString('o')
        ended_at          = $endedAt.ToString('o')
    }
}

function Get-CrashStatus {
    param(
        [Parameter(Mandatory = $true)]$RunInfo,
        [Parameter(Mandatory = $true)]$Play,
        [Parameter(Mandatory = $true)]$Crashes
    )
    $reasons = @()
    $isCrash = $false
    if ($Crashes.changed_during_run -and $Crashes.entries -gt 0) {
        $isCrash = $true
        $reasons += 'crashes.log changed during the run'
    }
    if ($Play.issues.device_removals.count -gt 0) {
        $isCrash = $true
        $reasons += 'device removal logged'
    }
    $status = 'unknown'
    if ($isCrash) {
        $status = 'crashed'
    }
    elseif ($Play.issues.stalls.count -gt 0) {
        $status = 'stalled'
        $reasons += 'stall warning logged'
    }
    elseif ($RunInfo.stopped_by_harness) {
        $status = 'stopped'
        $reasons += 'stopped by the harness after the window'
    }
    elseif ($null -ne $RunInfo.exit_code -and [long]$RunInfo.exit_code -ne 0) {
        $status = 'error'
        $reasons += ('process exit code {0}' -f $RunInfo.exit_code)
    }
    elseif ($null -ne $Play.exit.title_exit_code -and [long]$Play.exit.title_exit_code -ne 0) {
        $status = 'error'
        $reasons += ('title exit code {0}' -f $Play.exit.title_exit_code)
    }
    elseif ($Play.present) {
        $status = 'ok'
    }
    if ($reasons.Count -eq 0 -and $status -eq 'ok') {
        $reasons += 'no crash, stall, or device removal evidence; process exited 0'
    }
    return [ordered]@{
        status   = $status
        is_crash = $isCrash
        reason   = ($reasons -join '; ')
    }
}

function Test-CompileActivity {
    param([Parameter(Mandatory = $true)]$Play)
    $pipeline = $Play.pipeline
    if ($pipeline.listed.found -or $pipeline.workers.found -or $pipeline.render_phases.found -or
        $pipeline.input_released.found -or $pipeline.preload.found -or $pipeline.blobs.found -or
        $pipeline.left_out.count -gt 0 -or $pipeline.refused.count -gt 0) {
        return $true
    }
    $shaders = $Play.shaders
    if ($shaders.cache.found -or $shaders.replacements.found -or
        $shaders.replacement_refused.count -gt 0 -or $shaders.replacement_skipped.count -gt 0 -or
        $shaders.cache_open_failures.count -gt 0) {
        return $true
    }
    return $false
}

function Get-RunPhase {
    param(
        [Parameter(Mandatory = $true)]$RunInfo,
        [Parameter(Mandatory = $true)]$Play
    )
    if ($Play.time_markers.input_released.found) {
        return [ordered]@{
            phase  = 'playable'
            reason = ('input-released marker found at play.log line {0}; the title reached playable state' -f $Play.time_markers.input_released.line)
        }
    }
    if ($Play.time_markers.first_frame.found) {
        return [ordered]@{
            phase  = 'playable'
            reason = ('first-frame marker found at play.log line {0}; the title rendered a frame' -f $Play.time_markers.first_frame.line)
        }
    }

    $stopped = [bool]$RunInfo.timed_out -or [bool]$RunInfo.stopped_by_harness
    $exitText = $null
    if ($null -eq $RunInfo.exit_code) {
        $exitText = 'the process did not exit normally'
    }
    elseif ([long]$RunInfo.exit_code -ne 0) {
        $exitText = ('process exit code {0}' -f $RunInfo.exit_code)
    }
    elseif ($null -ne $Play.exit.title_exit_code -and [long]$Play.exit.title_exit_code -ne 0) {
        $exitText = ('title exit code {0}' -f $Play.exit.title_exit_code)
    }
    $activity = Test-CompileActivity -Play $Play

    if ($stopped) {
        $activityText = $(if ($activity) { ' with pipeline or shader activity logged' } else { '' })
        return [ordered]@{
            phase  = 'startup'
            reason = ('no first-frame or input-released marker; the harness stopped the run after the window{0}' -f $activityText)
        }
    }
    if ($null -ne $exitText -and $activity) {
        return [ordered]@{
            phase  = 'startup'
            reason = ('no first-frame or input-released marker; {0} while pipeline or shader activity was present' -f $exitText)
        }
    }
    if (-not $Play.present) {
        return [ordered]@{
            phase  = 'unknown'
            reason = 'no first-frame or input-released marker; play.log was not written'
        }
    }
    if ($null -ne $exitText) {
        return [ordered]@{
            phase  = 'unknown'
            reason = ('no first-frame or input-released marker; {0}, but no pipeline or shader activity was logged' -f $exitText)
        }
    }
    if ($activity) {
        return [ordered]@{
            phase  = 'unknown'
            reason = 'no first-frame or input-released marker; the process exited normally, so startup was not inferred despite pipeline or shader activity'
        }
    }
    return [ordered]@{
        phase  = 'unknown'
        reason = 'no first-frame or input-released marker; the process exited normally and no pipeline or shader activity was logged'
    }
}

function New-EvidenceEntry {
    param(
        [Parameter(Mandatory = $true)][int]$Pr,
        [Parameter(Mandatory = $true)][string]$Evidence,
        [Parameter(Mandatory = $true)][ValidateSet('captured', 'missing', 'needs-pr', 'needs-hardware')][string]$Status,
        [Parameter(Mandatory = $true)][string]$Reason,
        [string[]]$Fields = @()
    )
    return [ordered]@{
        pr       = $Pr
        evidence = $Evidence
        status   = $Status
        reason   = $Reason
        fields   = $Fields
    }
}

function Get-PerformanceEvidence {
    param([Parameter(Mandatory = $true)]$Report)
    $play = $Report.logs.play_log
    $frames = $play.frames
    $waits = $play.pipeline_waits
    $translation = $play.translation
    $memory = $play.memory
    $threads = $play.threads
    $driverCache = $play.driver_cache
    $device = $play.device
    $entries = @()

    $buildStatus = 'missing'
    $buildReason = 'no build line was found in play.log'
    if ($play.build.found) {
        $buildStatus = 'captured'
        $buildReason = ('phase={0}; build={1} ({2}); settings files={3}; cache={4}' -f
            $Report.run.phase,
            $play.build.label,
            $play.build.hash,
            @($Report.settings.files).Count,
            $Report.context.cache.mode)
    }
    $entries += (New-EvidenceEntry -Pr 1880 -Evidence 'phase/build/settings/cache' -Status $buildStatus -Reason $buildReason -Fields @('run.phase', 'logs.play_log.build', 'settings.files', 'cache', 'context'))

    $inputStatus = 'missing'
    $inputReason = 'no input-released line and no pipeline-wait line was logged'
    if ($play.time_markers.input_released.found -or $waits.count -gt 0) {
        $inputStatus = 'captured'
        $inputReason = ('input released={0}; pipeline wait samples={1}' -f (Format-Number $play.time_markers.input_released.found), (Format-Number $waits.count))
    }
    $entries += (New-EvidenceEntry -Pr 2056 -Evidence 'startup-wait env, input release, pipeline waits' -Status $inputStatus -Reason $inputReason -Fields @('time_markers.input_released', 'pipeline_waits'))

    $commitStatus = 'missing'
    $commitReason = 'no memory or commit-headroom line was logged'
    if ($memory.found -or $memory.commit_events.count -gt 0) {
        $commitStatus = 'captured'
        $commitReason = ('commit-low events={0}; peak private={1} MB; continuous headroom=needs-instrumentation' -f
            (Format-Number $memory.commit_events.count), (Format-Number $memory.max_private_mb))
    }
    $entries += (New-EvidenceEntry -Pr 2469 -Evidence 'commit-low events, memory peaks' -Status $commitStatus -Reason $commitReason -Fields @('memory.max_private_mb', 'memory.commit_events'))

    $frameStatus = 'missing'
    $frameReason = 'no frame-report sample was logged'
    if ($frames.count -gt 0 -or $waits.count -gt 0) {
        $frameStatus = 'captured'
        $frameReason = ('frame samples={0}; sample-based p99={1} fps, max={2} fps; pipeline waits={3}' -f
            (Format-Number $frames.count), (Format-Number $frames.fps.p99), (Format-Number $frames.fps.max), (Format-Number $waits.count))
    }
    $entries += (New-EvidenceEntry -Pr 2457 -Evidence 'frame samples p99/max, pipeline waits' -Status $frameStatus -Reason $frameReason -Fields @('frames.fps.p99', 'frames.fps.max', 'pipeline_waits'))

    $placementStatus = 'missing'
    $placementReason = 'no worker or thread-placement line was logged'
    if ($threads.workers.found -or $threads.placement.found) {
        $placementStatus = 'captured'
        $placementReason = ('workers={0}; placement={1}; bound={2}; none={3}' -f
            (Format-Number $threads.workers.workers), (Format-Number $threads.placement.found),
            (Format-Number $threads.placement.bound), (Format-Number $threads.placement.none))
    }
    $entries += (New-EvidenceEntry -Pr 2072 -Evidence 'workers/placement' -Status $placementStatus -Reason $placementReason -Fields @('threads.workers', 'threads.placement'))

    $translationStatus = 'missing'
    $translationReason = $translation.reason
    if ($translation.found) {
        $translationStatus = 'captured'
    }
    $entries += (New-EvidenceEntry -Pr 2016 -Evidence 'translation stats/reloads/retranslation time' -Status $translationStatus -Reason $translationReason -Fields @('translation.cache', 'translation.shader_cache', 'translation.timing'))

    if ($driverCache.found) {
        $entries += (New-EvidenceEntry -Pr 966 -Evidence 'driver cache' -Status 'captured' -Reason $driverCache.reason -Fields @('driver_cache'))
    }
    else {
        $entries += (New-EvidenceEntry -Pr 966 -Evidence 'driver cache' -Status 'needs-pr' -Reason $driverCache.reason -Fields @('driver_cache'))
    }

    $entries += (New-EvidenceEntry -Pr 2514 -Evidence 'needs restart scenario' -Status 'missing' -Reason 'the harness runs one launch; it has no restart scenario, so evidence that needs a process restart is not captured' -Fields @())

    $startupStatus = 'missing'
    $startupReason = 'no memory line was logged, so startup memory peaks are absent'
    if ($null -ne $memory.max_private_mb) {
        $startupStatus = 'captured'
        $startupReason = ('peak private={0} MB; peak resident={1} MB over {2} memory line(s)' -f
            (Format-Number $memory.max_private_mb), (Format-Number $memory.max_resident_mb), (Format-Number $memory.sample_count))
    }
    $entries += (New-EvidenceEntry -Pr 1945 -Evidence 'memory peaks/startup' -Status $startupStatus -Reason $startupReason -Fields @('memory.max_private_mb', 'memory.max_resident_mb'))

    $supportingFrameStatus = 'missing'
    $supportingFrameReason = 'no frame-report sample was logged'
    if ($frames.count -gt 0) {
        $supportingFrameStatus = 'captured'
        $supportingFrameReason = ('supporting sample-based p99={0} fps, max={1} fps over {2} samples' -f
            (Format-Number $frames.fps.p99), (Format-Number $frames.fps.max), (Format-Number $frames.count))
    }
    $entries += (New-EvidenceEntry -Pr 2505 -Evidence 'frame samples p99/max (supporting)' -Status $supportingFrameStatus -Reason $supportingFrameReason -Fields @('frames'))

    foreach ($pr in @(2416, 2256, 1983)) {
        $supportStatus = 'missing'
        $supportReason = 'no placement line and no frame-report sample was logged'
        if ($threads.placement.found -or $frames.count -gt 0) {
            $supportStatus = 'captured'
            $supportReason = ('placement lines={0}; frame samples={1} (supporting evidence only)' -f
                (Format-Number $threads.placement.samples.Count), (Format-Number $frames.count))
        }
        $entries += (New-EvidenceEntry -Pr $pr -Evidence 'placement/frame samples (supporting)' -Status $supportStatus -Reason $supportReason -Fields @('threads.placement', 'frames'))
    }

    foreach ($pr in @(627, 1956, 1883)) {
        $entries += (New-EvidenceEntry -Pr $pr -Evidence 'hardware-only validation' -Status 'needs-hardware' -Reason 'requires the title on real hardware; the harness did not run the game' -Fields @())
    }

    $summary = [ordered]@{
        captured       = 0
        missing        = 0
        needs_pr       = 0
        needs_hardware = 0
        total          = $entries.Count
    }
    foreach ($entry in $entries) {
        switch ($entry.status) {
            'captured' { $summary.captured++ }
            'missing' { $summary.missing++ }
            'needs-pr' { $summary.needs_pr++ }
            'needs-hardware' { $summary.needs_hardware++ }
        }
    }

    return [ordered]@{
        summary = $summary
        matrix  = @($entries)
    }
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

try {
    $generatedAt = [DateTimeOffset]::UtcNow
    $basePath = (Get-Location).Path
    $runtimePath = Resolve-FullPath -Path $RuntimeDir -Base $basePath
    $gamePath = Resolve-FullPath -Path $GameDir -Base $basePath

    if ([string]::IsNullOrWhiteSpace($OutDir)) {
        $localAppData = $env:LOCALAPPDATA
        if ([string]::IsNullOrWhiteSpace($localAppData)) {
            $localAppData = [Environment]::GetFolderPath([System.Environment+SpecialFolder]::LocalApplicationData)
        }
        if ([string]::IsNullOrWhiteSpace($localAppData)) {
            throw 'cannot find LOCALAPPDATA; pass -OutDir explicitly'
        }
        $outPath = Join-Path $localAppData 'larp\bench'
    }
    else {
        $outPath = Resolve-FullPath -Path $OutDir -Base $basePath
    }
    $outPath = [System.IO.Path]::GetFullPath($outPath)
    $marker = Find-SourceMarker -Path $outPath
    if ($null -ne $marker) {
        throw ("refusing OutDir '{0}': it is inside a larp source tree (marker: {1}). Choose a path outside any directory that contains .larp-root." -f $outPath, $marker)
    }
    if (Test-Path -LiteralPath $outPath -PathType Leaf) {
        throw ("OutDir is a file, not a directory: {0}" -f $outPath)
    }

    if (-not (Test-Path -LiteralPath $runtimePath -PathType Container)) {
        throw ("RuntimeDir does not exist: {0}" -f $runtimePath)
    }
    if (-not (Test-Path -LiteralPath $gamePath -PathType Container)) {
        throw ("GameDir does not exist: {0}" -f $gamePath)
    }

    if ([string]::IsNullOrWhiteSpace($LarpExe)) {
        $larpPath = Join-Path $runtimePath 'bin\larp.exe'
    }
    else {
        $larpPath = Resolve-FullPath -Path $LarpExe -Base $basePath
    }
    if (-not (Test-Path -LiteralPath $larpPath -PathType Leaf)) {
        throw ("larp.exe not found: {0}. Pass -LarpExe or place it at RuntimeDir\bin\larp.exe." -f $larpPath)
    }

    $gameExe = Join-Path $gamePath 'game_scarlett_master.exe'
    if (-not (Test-Path -LiteralPath $gameExe -PathType Leaf)) {
        throw ("game_scarlett_master.exe not found in GameDir: {0}" -f $gamePath)
    }

    $baselineObject = $null
    $script:BaselinePath = $null
    if (-not [string]::IsNullOrWhiteSpace($Baseline)) {
        $script:BaselinePath = Resolve-FullPath -Path $Baseline -Base $basePath
        if (-not (Test-Path -LiteralPath $script:BaselinePath -PathType Leaf)) {
            throw ("Baseline report not found: {0}" -f $script:BaselinePath)
        }
        $baselineObject = Get-Content -LiteralPath $script:BaselinePath -Raw | ConvertFrom-Json
        if ($null -eq (Get-ObjectValue $baselineObject 'schema_version')) {
            throw ("Baseline is not a bench report (missing schema_version): {0}" -f $script:BaselinePath)
        }
    }

    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    if ([string]::IsNullOrWhiteSpace($Label)) {
        $safeLabel = $Profile
    }
    else {
        $safeLabel = ($Label -replace '[^A-Za-z0-9._-]+', '-').Trim('-')
        if ([string]::IsNullOrEmpty($safeLabel)) {
            $safeLabel = $Profile
        }
    }
    $runId = '{0}-{1}' -f $stamp, $safeLabel
    $runDir = Join-Path $outPath $runId
    $suffix = 1
    while (Test-Path -LiteralPath $runDir) {
        $runId = '{0}-{1}-{2}' -f $stamp, $safeLabel, $suffix
        $runDir = Join-Path $outPath $runId
        $suffix++
    }
    $logsDir = Join-Path $runDir 'logs'
    New-Directory $logsDir
    $playLogPath = Join-Path $logsDir 'play.log'

    if ($DryRun) {
        $cacheDir = Join-Path $runDir 'dry-run\cache'
        $dataDir = Join-Path $runDir 'dry-run\data'
        New-Directory $cacheDir
        New-Directory $dataDir
        Initialize-DryRunFixtures -CacheDir $cacheDir -DataDir $dataDir
    }
    else {
        if ($ColdCache) {
            $cacheDir = Join-Path $runDir 'cache'
        }
        else {
            $cacheDir = Join-Path $runtimePath 'cache'
        }
        $dataDir = Join-Path $runtimePath 'data'
        New-Directory $cacheDir
        New-Directory $dataDir
    }

    if ($DryRun -or $ColdCache) {
        $pipelineCacheDir = Join-Path $cacheDir 'pipelines'
    }
    else {
        $pipelineCacheDir = $null
    }

    $script:RedactPaths = @(
        $runDir,
        $cacheDir,
        $dataDir,
        $runtimePath,
        $gamePath,
        $outPath,
        $env:USERPROFILE,
        $env:TEMP,
        $env:LOCALAPPDATA
    ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Unique | Sort-Object -Property Length -Descending

    $cacheBefore = Get-CacheSnapshot -CacheDir $cacheDir
    $settingsBefore = Get-SettingsHashes -RuntimeDir $runtimePath -DataDir $dataDir
    $crashesBefore = Get-CrashHashes -DataDir $dataDir

    if ($DryRun) {
        $runInfo = Invoke-DryRun -LogPath $playLogPath -CacheDir $cacheDir -Profile $Profile -GameDir $gamePath -GameExe $gameExe -LarpExe $larpPath -DataDir $dataDir -PipelineCacheDir $pipelineCacheDir -Scenario $DryRunScenario
    }
    else {
        $runInfo = Invoke-LarpProcess -LarpExe $larpPath -GameExe $gameExe -Profile $Profile -Seconds $Seconds -GameDir $gamePath -RuntimeDir $runtimePath -CacheDir $cacheDir -DataDir $dataDir -LogPath $playLogPath -PipelineCacheDir $pipelineCacheDir
    }

    $cacheAfter = Get-CacheSnapshot -CacheDir $cacheDir
    $settingsAfter = Get-SettingsHashes -RuntimeDir $runtimePath -DataDir $dataDir
    $settings = Merge-SettingsHashes -Before $settingsBefore -After $settingsAfter
    $play = Parse-PlayLog -Path $playLogPath

    $crashPath = Select-CrashFile -DataDir $dataDir -TitleId $play.title.id -BeforeHashes $crashesBefore
    $crashes = Parse-CrashLog -Path $crashPath -BeforeHashes $crashesBefore
    $crash = Get-CrashStatus -RunInfo $runInfo -Play $play -Crashes $crashes
    $phase = Get-RunPhase -RunInfo $runInfo -Play $play

    $cacheMode = 'warm (runtime cache)'
    if ($DryRun) {
        $cacheMode = 'synthetic (dry run)'
    }
    elseif ($ColdCache) {
        $cacheMode = 'cold (run-specific cache)'
    }
    $context = [ordered]@{
        phase    = $phase.phase
        build    = [ordered]@{
            found = [bool]$play.build.found
            label = $play.build.label
            hash  = $play.build.hash
        }
        console  = [ordered]@{
            found = [bool]$play.console.found
            value = $play.console.value
        }
        adapter  = $play.device
        settings = [ordered]@{
            files   = @($settings.files).Count
            changed = [bool]$settings.changed
        }
        cache    = [ordered]@{
            mode        = $cacheMode
            cold_cache  = [bool]$ColdCache
            dry_run     = [bool]$DryRun
        }
    }

    $report = [ordered]@{
        schema_version = $script:SchemaVersion
        generated_at   = $generatedAt.ToString('o')
        dry_run        = [bool]$DryRun
        cold_cache     = [bool]$ColdCache
        harness        = [ordered]@{
            name    = 'scripts/bench.ps1'
            version = $script:HarnessVersion
            host_os = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
        }
        run            = [ordered]@{
            id                 = $runId
            label              = $(if ([string]::IsNullOrWhiteSpace($Label)) { $Profile } else { $Label })
            profile            = $Profile
            seconds_requested  = [long]$Seconds
            wall_seconds       = $runInfo.wall_seconds
            exit_code          = $runInfo.exit_code
            timed_out          = [bool]$runInfo.timed_out
            stopped_by_harness = [bool]$runInfo.stopped_by_harness
            stop_method        = $runInfo.stop_method
            phase              = $phase.phase
            phase_reason       = $phase.reason
            launched           = [bool]$runInfo.launched
            command            = $runInfo.command
            environment        = $runInfo.environment
        }
        paths          = [ordered]@{
            runtime_dir  = $runtimePath
            game_dir     = $gamePath
            cache_dir    = $cacheDir
            data_dir     = $dataDir
            out_dir      = $outPath
            run_dir      = $runDir
            play_log     = $playLogPath
            crashes_log  = $crashPath
            baseline     = $script:BaselinePath
        }
        cache          = [ordered]@{
            before = $cacheBefore
            after  = $cacheAfter
            delta  = (Get-CacheDelta -Before $cacheBefore -After $cacheAfter)
        }
        settings       = $settings
        logs           = [ordered]@{
            play_log    = $play
            crashes_log = $crashes
        }
        crash          = $crash
        context        = $context
        missing        = @()
        performance_evidence = $null
        baseline       = $null
    }

    if (-not $play.present) { [void]$script:Missing.Add('play_log') }
    if (-not $play.build.found) { [void]$script:Missing.Add('logs.play_log.build_hash') }
    if (-not $play.console.found) { [void]$script:Missing.Add('logs.play_log.console') }
    if (-not $play.title.found) { [void]$script:Missing.Add('logs.play_log.title_id') }
    if (-not $play.time_markers.title_start.found) { [void]$script:Missing.Add('logs.play_log.title_start') }
    if (-not $play.time_markers.first_frame.found) { [void]$script:Missing.Add('logs.play_log.first_frame') }
    if (-not $play.time_markers.first_present.found) { [void]$script:Missing.Add('logs.play_log.first_present') }
    if (-not $play.pipeline.listed.found) { [void]$script:Missing.Add('logs.play_log.pipeline.listed') }
    if (-not $play.pipeline.render_phases.found) { [void]$script:Missing.Add('logs.play_log.pipeline.render_phases') }
    if (-not $play.pipeline.input_released.found) { [void]$script:Missing.Add('logs.play_log.pipeline.input_released') }
    if (-not $play.pipeline.blobs.found) { [void]$script:Missing.Add('logs.play_log.pipeline.blobs (debug builds)') }
    if (-not $play.shaders.cache.found) { [void]$script:Missing.Add('logs.play_log.shader_cache_hits_misses (debug builds)') }
    if (-not $play.shaders.replacements.found) { [void]$script:Missing.Add('logs.play_log.shader_replacements (debug builds)') }
    if ($null -eq $play.exit.title_exit_code) { [void]$script:Missing.Add('logs.play_log.title_exit_code') }
    if (-not $crashes.present) { [void]$script:Missing.Add('logs.crashes_log') }
    if ($play.issues.stalls.count -eq 0) { [void]$script:Missing.Add('logs.play_log.stall') }
    if ($play.issues.device_removals.count -eq 0) { [void]$script:Missing.Add('logs.play_log.device_removal') }
    if ($play.frames.count -eq 0) { [void]$script:Missing.Add('logs.play_log.frames (5-second frame-report samples)') }
    if ($play.pipeline_waits.count -eq 0) { [void]$script:Missing.Add('logs.play_log.pipeline_waits') }
    if (-not $play.translation.found) { [void]$script:Missing.Add('logs.play_log.translation (debug builds)') }
    if (-not $play.memory.found) { [void]$script:Missing.Add('logs.play_log.memory') }
    [void]$script:Missing.Add('logs.play_log.memory_commit_headroom (no continuous line; needs instrumentation)')
    if (-not $play.threads.placement.found) { [void]$script:Missing.Add('logs.play_log.thread_placement') }
    if (-not $play.device.found) { [void]$script:Missing.Add('logs.play_log.host_device') }
    if (-not $play.driver_cache.found) { [void]$script:Missing.Add('logs.play_log.driver_cache (needs PR #966)') }
    $report.missing = @($script:Missing)
    $report.performance_evidence = Get-PerformanceEvidence -Report $report

    if ($null -ne $baselineObject) {
        $report.baseline = Get-BaselineComparison -Report $report -Base $baselineObject
    }

    $jsonPath = Join-Path $runDir 'report.json'
    $markdownPath = Join-Path $runDir 'summary.md'
    Write-TextFile -Path $jsonPath -Text ((ConvertTo-StableJson -Value $report) + "`n")
    Write-MarkdownSummary -Report $report -Path $markdownPath

    Write-Host ('larp benchmark: {0}' -f $runId)
    Write-Host ('Profile: {0}; wall {1} s; exit {2}; crash status {3}; phase {4}' -f $Profile, (Format-Number $report.run.wall_seconds), (Format-Number $report.run.exit_code), $report.crash.status, $report.run.phase)
    Write-Host ('Report:  {0}' -f $jsonPath)
    Write-Host ('Summary: {0}' -f $markdownPath)
    if ($null -ne $report.baseline) {
        Write-Host 'Baseline deltas:'
        Write-Host ('  wall time:            {0}' -f (Format-DeltaLine $report.baseline.deltas.wall_seconds))
        Write-Host ('  render phases wait:   {0}' -f (Format-DeltaLine $report.baseline.deltas.compile.render_phases_ms))
        Write-Host ('  pipelines made:       {0}' -f (Format-DeltaLine $report.baseline.deltas.compile.made))
        Write-Host ('  loaded with blob:     {0}' -f (Format-DeltaLine $report.baseline.deltas.compile.loaded_with_blob))
        Write-Host ('  created without blob: {0}' -f (Format-DeltaLine $report.baseline.deltas.compile.created_without_blob))
        Write-Host ('  blob create-without:  {0}' -f (Format-DeltaLine $report.baseline.deltas.compile.blob_create_without_ms))
        Write-Host ('  cache size:           {0}' -f (Format-DeltaLine $report.baseline.deltas.cache.bytes -Bytes))
        Write-Host ('  crash status:         {0} -> {1}' -f $report.baseline.deltas.crash_status.baseline, $report.baseline.deltas.crash_status.current)
    }
    exit 0
}
catch {
    [Console]::Error.WriteLine(('bench: {0}' -f $_.Exception.Message))
    if ($env:BENCH_DEBUG) {
        [Console]::Error.WriteLine($_.ScriptStackTrace)
    }
    exit 1
}
