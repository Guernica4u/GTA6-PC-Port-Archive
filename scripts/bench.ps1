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

    [ValidateSet('default', 'startup-stopped', 'playable-first-frame', 'clean-no-markers')]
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
        [ValidateSet('default', 'startup-stopped', 'playable-first-frame', 'clean-no-markers')]
        [string]$Scenario = 'default'
    )
    $lines = @(
        'build          LARP dry-run (b99f876b74d4a77f)',
        'mapped at      0x7ff600000000 (preferred 0x140000000)',
        'title          7952987A, storage C:\Users\BenchUser\Larp\data\7952987A\storage (0 MB)',
        'console        Series X',
        '2026-12-06T12:00:00.000000Z  INFO larp_gpu::pipeline::make: pipelines: those of the title''s creations in earlier runs are queued listed=58003 queued=57000 quad_mask_variants=1200 without_a_stored_shader=1003 ms=120',
        '2026-12-06T12:00:00.100000Z  INFO larp_gpu::pipeline::make: host pipeline workers: started workers=24 while_held=24 logical=32 ram_gib=Some(64)',
        '2026-12-06T12:00:20.000000Z  INFO larp_gpu::pipeline::make: pipelines: the title''s render phases are built, it was held until every queued pipeline was made queued_at_its_start=0 ms=23',
        '2026-12-06T12:00:25.000000Z  INFO larp_gpu::pipeline::make: pipelines: every queued one is made, the title gets its input made=58003 resident_graphics=0 loaded_with_blob=57000 skipped_with_blob=0 created_without_blob=1003',
        '2026-12-06T12:00:25.100000Z DEBUG larp_gpu::queue: present: draws and dispatches since the last line, and those run on the host frame=256 draws=10 drawn=10 dispatches=5 dispatched=5',
        '2026-12-06T12:00:26.000000Z DEBUG larp_gpu::queue: shaders: from the cache and translated so far hits=120000 misses=500',
        '2026-12-06T12:00:26.100000Z DEBUG larp_gpu::shader_replace: shader replacements since the start: programs replaced, of which without a translation, files refused, files for programs that do not translate replaced=7 without_translation=0 refused=1 untranslated=0',
        '2026-12-06T12:00:26.200000Z  WARN larp_gpu::shader_replace: shader replacement refused: file=C:\Users\BenchUser\Larp Folder\shader-replace\bad.shader; the translation is used',
        '2026-12-06T12:03:20.000000Z DEBUG larp_gpu::pipeline::blobs: pipeline blobs since the start: pipelines created with their blob and made without one at=200 loaded_with_blob=57000 made_without=1003 no_entry=900 damaged=3 refused=100 with E_INVALIDARG written=57000 written_mb=4096.0 write_failed=0 no_blob_from_host=0 queue_now=0 queue_peak=64 writes="57000 in 120000.0 ms, longest 250.0 ms" get_cached_blob="57000 in 60000.0 ms, longest 100.0 ms" reads="57000 in 30000.0 ms, longest 80.0 ms" create_with_blob="compute 100 in 200.0 ms, longest 10.0 ms; graphics 56000 in 90000.0 ms, longest 200.0 ms; mesh 900 in 1000.0 ms, longest 5.0 ms" create_without="compute 3 in 4.0 ms, longest 2.0 ms; graphics 1000 in 5000.0 ms, longest 30.0 ms; mesh 0 in 0.0 ms, longest 0.0 ms" blob_mb="compute 1.0; graphics 4000.0; mesh 95.0"',
        '2026-12-06T12:03:20.100000Z  INFO larp_gpu::pipeline::make: pipeline: left out pipeline=example reason="named in LARP_LEAVE_OUT"',
        '2026-12-06T12:03:20.200000Z  INFO larp_hle::modules::kernel: title: exits code=0 from=example',
        'title exited with 0'
    )
    $wallSeconds = 42.5
    $exitCode = [long]0
    $timedOut = $false
    $stopped = $false
    $stopMethod = $null
    switch ($Scenario) {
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
        missing        = @()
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
    $report.missing = @($script:Missing)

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
