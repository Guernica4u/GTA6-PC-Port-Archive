# Standing upstream mirror: keep a copy of every audited upstream project
# outside this repository, where a GitHub takedown cannot reach it.
#
# On 2026-12-01 and 2026-12-03 GitHub answered a wave of the upstream console
# port projects with HTTP 451 (DMCA): a repository that only exists on GitHub
# is gone when that happens. This script is the machine-local answer. For every
# repo in scripts/mirror/upstreams.toml that is not marked `skip` it:
#
#   1. probes GitHub with `gh api repos/<owner>/<repo>` (3 tries; a 75 s wait
#      on a rate-limit/secondary/abuse answer, as the 2026-12-09 audit did) and
#      classifies the answer: live, archived, 404, 451/DMCA (the block JSON) or
#      error. A missing repo (404/451) is recorded and the run goes on;
#   2. clones it as a bare mirror (`git clone --mirror`) or refreshes the
#      existing mirror (`git -C <mirror> fetch --prune`);
#   3. appends one line to <dest>/manifest.jsonl: checked_at, slug, status,
#      default_branch, head sha (`git rev-parse HEAD`), size (KiB, GitHub's)
#      and whether a bundle was written;
#   4. with -Bundles, writes a cold `git bundle create <dest>.bundle --all`.
#
# <dest>/README.txt is refreshed with the restore instructions.
#
#   scripts\mirror-upstreams.ps1 -Dest D:\mirror\upstreams
#   scripts\mirror-upstreams.ps1 -Dest D:\mirror\upstreams -Bundles
#   scripts\mirror-upstreams.ps1 -Dest E:\mirror-upstreams -Limit 5
#   scripts\mirror-upstreams.ps1 -DryRun
#   scripts\mirror-upstreams.ps1 -SelfTest
#
# -Dest must be outside the repository: the mirror holds other projects' code,
# which the asset policy forbids inside the tree, and it is never committed.
# -DryRun prints the HTTP paths and exact git commands without a network call
# or a write. -SelfTest is offline: it checks the config parser, the status
# classifier, the manifest line shape and the README text on fixtures (a temp
# folder, removed afterwards); it runs no git and asks GitHub nothing.
param(
    [string]$Config,
    [string]$Dest,
    [switch]$SelfTest,
    [switch]$DryRun,
    [switch]$Bundles,
    [int]$Limit = 0
)

$ErrorActionPreference = 'Continue'
$script:JqMeta = '{full_name,default_branch,archived,size,private}'
$script:Statuses = @('live', 'archived', '404', '451-dmca', '403', 'error')

# ------------------------------------------------------------------ config ---
# The config is a TOML subset, no TOML library: repeated `[[repo]]` tables with
# `name = "owner/repo"` and the optional `skip = true` and `note = "..."`.
# Comments (`#`) and blank lines are ignored; anything else is a clear error
# with its line number, because a silently ignored repo is a repo not mirrored.

function ConvertFrom-ConfigString([string]$Value, [int]$Line) {
    $m = [regex]::Match($Value, '^"([^"]*)"$')
    if (-not $m.Success) {
        throw "config line ${Line}: the value must be a double-quoted string, got: $Value"
    }
    return $m.Groups[1].Value
}

function ConvertFrom-MirrorConfig([string]$Text) {
    $entries = [System.Collections.Generic.List[object]]::new()
    $names = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    $entry = $null
    $lineNo = 0
    foreach ($raw in ($Text -split "`r?`n")) {
        $lineNo++
        $line = $raw.Trim()
        if ($line.Length -eq 0) { continue }
        if ($line.StartsWith('#')) { continue }
        if ($line -eq '[[repo]]') {
            if ($null -ne $entry) { $entries.Add($entry) }
            $entry = [PSCustomObject]@{ Name = $null; Skip = $false; Note = ''; Line = $lineNo }
            continue
        }
        if ($line.StartsWith('[')) {
            throw "config line ${lineNo}: only [[repo]] tables are supported by this parser, got: $line"
        }
        if ($null -eq $entry) {
            throw "config line ${lineNo}: a key outside a [[repo]] table (is the first [[repo]] line missing?): $line"
        }
        $m = [regex]::Match($line, '^([A-Za-z_][A-Za-z0-9_-]*)\s*=\s*(.+)$')
        if (-not $m.Success) {
            throw "config line ${lineNo}: expected a 'key = value' line, got: $line"
        }
        $key = $m.Groups[1].Value
        $value = $m.Groups[2].Value.Trim()
        if ($key -eq 'name') {
            if ($null -ne $entry.Name) {
                throw "config line ${lineNo}: a second 'name' for the [[repo]] table at line $($entry.Line)"
            }
            $entry.Name = ConvertFrom-ConfigString $value $lineNo
        } elseif ($key -eq 'skip') {
            if ($value -eq 'true') { $entry.Skip = $true }
            elseif ($value -eq 'false') { $entry.Skip = $false }
            else { throw "config line ${lineNo}: skip must be true or false (not a string), got: $value" }
        } elseif ($key -eq 'note') {
            if ($entry.Note.Length -gt 0) {
                throw "config line ${lineNo}: a second 'note' for the [[repo]] table at line $($entry.Line)"
            }
            $entry.Note = ConvertFrom-ConfigString $value $lineNo
        } else {
            throw "config line ${lineNo}: unknown key '$key' (only name, skip and note are read)"
        }
    }
    if ($null -ne $entry) { $entries.Add($entry) }

    foreach ($one in $entries) {
        if ($null -eq $one.Name) {
            throw "config: the [[repo]] table at line $($one.Line) has no 'name'"
        }
        if ($one.Name -notmatch '^[A-Za-z0-9][A-Za-z0-9_.-]*/[A-Za-z0-9][A-Za-z0-9_.-]*$') {
            throw "config: name = '$($one.Name)' is not owner/repo"
        }
        if (-not $names.Add($one.Name)) {
            throw "config: $($one.Name) is listed more than once"
        }
    }
    return $entries
}

# -------------------------------------------------------------- classifier ---
# What one `gh api repos/<slug>` attempt says, from its exit code and its text.
# Pure, so -SelfTest can feed it the fixtures below. The 451 case is checked
# before 404 because GitHub's block text names the DMCA notice and may carry
# other numbers in it; a 404 is a repo that is gone or renamed, a 451 is one
# that a takedown removed.

function Get-ProbeStatus([bool]$Ok, [string]$Text) {
    if ($Ok) {
        if ($Text -match '"archived"\s*:\s*true') { return 'archived' }
        return 'live'
    }
    if ($Text -match '451|DMCA|dmca') { return '451-dmca' }
    if ($Text -match '404|Not Found') { return '404' }
    if ($Text -match '403|Forbidden|forbidden') { return '403' }
    return 'error'
}

# The JSON gh printed, or $null: stdout only, one line or pretty-printed.
function ConvertFrom-RepoJson([string]$Text) {
    if ([string]::IsNullOrEmpty($Text)) { return $null }
    try { return ($Text | ConvertFrom-Json) } catch { return $null }
}

# ---------------------------------------------------------------- manifest ---
# One line per repo checked, append-only history: a repo that goes 451 later is
# a new line with status 451-dmca, not a rewritten past.

function New-ManifestLine([string]$CheckedAt, [string]$Slug, [string]$Status, [string]$DefaultBranch, [string]$Head, [long]$Size, [bool]$Bundle) {
    $line = [ordered]@{
        checked_at     = $CheckedAt
        slug           = $Slug
        status         = $Status
        default_branch = $DefaultBranch
        head           = $Head
        size           = $Size
        bundle         = $Bundle
    }
    return (ConvertTo-Json -InputObject $line -Compress)
}

function Test-ManifestLine([string]$Line) {
    if ([string]::IsNullOrEmpty($Line)) { return $false }
    if ($Line.Contains("`n") -or $Line.Contains("`r")) { return $false }
    $json = $null
    try { $json = $Line | ConvertFrom-Json } catch { return $false }
    if ($null -eq $json) { return $false }
    $wanted = @('checked_at', 'slug', 'status', 'default_branch', 'head', 'size', 'bundle')
    $actual = @($json.PSObject.Properties | ForEach-Object { $_.Name })
    if ($actual.Count -ne $wanted.Count) { return $false }
    foreach ($key in $wanted) {
        if ($actual -notcontains $key) { return $false }
    }
    if ($json.slug -notmatch '^[A-Za-z0-9][A-Za-z0-9_.-]*/[A-Za-z0-9][A-Za-z0-9_.-]*$') { return $false }
    if ($script:Statuses -notcontains $json.status) { return $false }
    # PowerShell (7) may hand an ISO timestamp back as a DateTime, 5.1 as a
    # string: both are the checked_at the line was written with.
    if ($json.checked_at -is [datetime]) {
        if ($json.checked_at -eq [datetime]::MinValue) { return $false }
    } elseif (-not ($json.checked_at -is [string]) -or [string]::IsNullOrEmpty($json.checked_at)) { return $false }
    if (-not ($json.default_branch -is [string])) { return $false }
    if (-not ($json.head -is [string])) { return $false }
    if ($json.head.Length -gt 0 -and $json.head -notmatch '^[0-9a-f]{40,64}$') { return $false }
    if (-not ($json.size -is [int] -or $json.size -is [long] -or $json.size -is [double])) { return $false }
    if ($json.size -lt 0) { return $false }
    if (-not ($json.bundle -is [bool])) { return $false }
    return $true
}

# ------------------------------------------------------------ destination ---

function Test-IsInsidePath([string]$Parent, [string]$Child) {
    $p = [IO.Path]::GetFullPath($Parent).TrimEnd([char]'\', [char]'/')
    $c = [IO.Path]::GetFullPath($Child).TrimEnd([char]'\', [char]'/')
    if ($c -ieq $p) { return $true }
    return $c.StartsWith($p + [IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)
}

# -------------------------------------------------------------- README.txt ---
# Written with every run; the mirror must explain itself where it is found,
# and the only copy that survives a takedown is the local one.

function New-MirrorReadme {
    return @'
ReVIctory standing upstream mirror
==================================

This folder is NOT part of the ReVIctory repository and is never committed: it
holds other projects' source code, and the repository's asset policy allows
only small text files written by this project. Keep it outside the tree.

Why it exists: on 2026-12-01 and 2026-12-03 GitHub blocked a wave of the
upstream console-port projects with HTTP 451 (DMCA). A repository that only
exists on GitHub is gone when that happens; these bare mirrors are not.

What is here
  <owner>/<repo>.git      a `git clone --mirror` of the upstream repository
  <owner>/<repo>.bundle   with -Bundles: every ref in one cold git bundle
  manifest.jsonl          one JSON line per repo checked: checked_at, slug,
                          status, default_branch, head, size (KiB, from the
                          GitHub API), bundle (whether a bundle was written)
  README.txt              this file

Refresh (weekly is enough; the repo list is scripts/mirror/upstreams.toml):
  scripts\mirror-upstreams.ps1 -Dest <this folder>
  scripts\mirror-upstreams.ps1 -Dest <this folder> -Bundles
A repo that answers 404 or 451 is listed in manifest.jsonl with that status and
does not fail the run; the DMCA-blocked ones are skip = true in the config.

Restore one project
  git clone <this folder>\<owner>\<repo>.git <where>
  git bundle verify <this folder>\<owner>\<repo>.bundle
  git clone <this folder>\<owner>\<repo>.bundle <where>
  git -C <where> remote set-url origin https://github.com/<owner>/<repo>.git

Schedule (Task Scheduler, PowerShell):
  pwsh -NoProfile -File <repo>\scripts\mirror-upstreams.ps1 -Dest <this folder>
  weekly, "Start in" the repository root, run whether the user is logged on or
  not; -Bundles makes the weekly pass longer and needs disk for every ref.
'@
}

# ------------------------------------------------------------ native calls ---
# stdout is captured for parsing, stderr is kept for the error message: gh's
# error JSON and git's messages arrive on stderr, a captured JSON on stdout.

function Invoke-Captured([string]$Exe, [string[]]$Arguments) {
    $errFile = [IO.Path]::GetTempFileName()
    try {
        $out = & $Exe @Arguments 2>$errFile
        $code = $LASTEXITCODE
        $text = (@($out) | ForEach-Object { $_.ToString() }) -join "`n"
        $err = ''
        if (Test-Path -LiteralPath $errFile) { $err = [string](Get-Content -LiteralPath $errFile -Raw) }
        if ($null -ne $err -and $err.Length -gt 0) {
            if ($text.Length -gt 0) { $text = $text + "`n" }
            $text = $text + $err.Trim()
        }
        return @{ Ok = ($code -eq 0); Code = $code; Text = $text }
    } finally {
        Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue
    }
}

# `gh api repos/<slug> --jq ...`, 3 tries, 75 s on a rate-limit style answer
# (the 2026-12-09 audit's collect.ps1 sleeps the same 75 s).
function Invoke-GhProbe([string]$Slug) {
    $last = ''
    $attempts = 0
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $attempts = $attempt
        $result = Invoke-Captured 'gh' @('api', "repos/$Slug", '--jq', $script:JqMeta)
        if ($result.Ok) { return @{ Ok = $true; Text = $result.Text; Attempts = $attempt } }
        $last = $result.Text
        if ($last -match 'rate limit|secondary|abuse') {
            if ($attempt -lt 3) {
                Write-Warning "GitHub rate limit on $Slug (try $attempt of 3): waiting 75 s"
                Start-Sleep -Seconds 75
            }
            continue
        }
        break
    }
    if ($last -match 'rate limit|secondary|abuse') {
        $last = $last + "`nrate limit exhausted after $attempts tries"
    }
    return @{ Ok = $false; Text = $last; Attempts = $attempts }
}

# ------------------------------------------------------------------- dry run ---

function Write-DryRun([object[]]$Entries, [int]$LimitValue, [string]$DestDisplay) {
    $toMirror = @($Entries | Where-Object { -not $_.Skip })
    $skipped = @($Entries | Where-Object { $_.Skip })
    $planned = $toMirror
    if ($LimitValue -gt 0 -and $planned.Count -gt $LimitValue) {
        $planned = @($planned | Select-Object -First $LimitValue)
    }
    $manifest = Join-Path $DestDisplay 'manifest.jsonl'
    $readme = Join-Path $DestDisplay 'README.txt'
    Write-Host "dry run: no network, no clone, no fetch, no write"
    Write-Host "config: $script:ConfigPath"
    Write-Host "  $($Entries.Count) repos: $($toMirror.Count) to mirror, $($skipped.Count) skip"
    Write-Host "dest:   $DestDisplay"
    if ($LimitValue -gt 0) { Write-Host "limit:  $LimitValue ($($planned.Count) of $($toMirror.Count) will be checked)" }
    Write-Host ''
    Write-Host 'per repo, in this order:'
    Write-Host "  gh api repos/<owner>/<repo> --jq '$($script:JqMeta)'"
    Write-Host '  git clone --mirror https://github.com/<owner>/<repo>.git <dest>/<owner>/<repo>.git   (new)'
    Write-Host '  git -C <dest>/<owner>/<repo>.git fetch --prune                                       (existing)'
    Write-Host '  git -C <dest>/<owner>/<repo>.git rev-parse HEAD'
    if ($Bundles) {
        Write-Host '  git -C <dest>/<owner>/<repo>.git bundle create <dest>/<owner>/<repo>.bundle --all'
    }
    Write-Host "  append to $manifest :"
    Write-Host '    {"checked_at":"<run start, UTC>","slug":"<owner>/<repo>","status":"live|archived|404|451-dmca|403|error","default_branch":"<api>","head":"<git rev-parse HEAD>","size":<api KiB>,"bundle":false}'
    Write-Host '  status is from the probe: 404 and 451-dmca do not fail the run, error and 403 do'
    Write-Host "  write/refresh $readme"
    Write-Host ''
    if ($skipped.Count -gt 0) {
        Write-Host "skip (not probed, not cloned):"
        foreach ($one in $skipped) {
            $why = $one.Note
            if ([string]::IsNullOrEmpty($why)) { $why = '(no note)' }
            Write-Host "  - $($one.Name): $why"
        }
        Write-Host ''
    }
    $i = 0
    foreach ($one in $planned) {
        $i++
        $parts = $one.Name.Split('/')
        $mirror = Join-Path $DestDisplay (Join-Path $parts[0] ($parts[1] + '.git'))
        Write-Host ("[{0}/{1}] {2}" -f $i, $planned.Count, $one.Name)
        Write-Host "  gh api repos/$($one.Name) --jq '$($script:JqMeta)'"
        Write-Host "  git clone --mirror https://github.com/$($one.Name).git `"$mirror`"   (if missing)"
        Write-Host "  git -C `"$mirror`" fetch --prune                                      (if present)"
        Write-Host "  git -C `"$mirror`" rev-parse HEAD"
        if ($Bundles) {
            $bundle = Join-Path $DestDisplay (Join-Path $parts[0] ($parts[1] + '.bundle'))
            Write-Host "  git -C `"$mirror`" bundle create `"$bundle`" --all"
        }
    }
}

# ---------------------------------------------------------------- -SelfTest ---

function Add-MirrorCheck([System.Collections.Generic.List[object]]$Checks, [string]$Name, [scriptblock]$Body) {
    try {
        $ok = [bool](& $Body)
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $ok; Error = $null })
    } catch {
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $false; Error = $_.Exception.Message })
    }
}

function Test-ParserThrows([string]$Text, [string]$Pattern) {
    try {
        [void](ConvertFrom-MirrorConfig $Text)
        return $false
    } catch {
        return ($_.Exception.Message -match $Pattern)
    }
}

function Invoke-MirrorSelfTest {
    $checks = [System.Collections.Generic.List[object]]::new()
    $temp = Join-Path ([IO.Path]::GetTempPath()) ('revictory-mirror-selftest-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $temp | Out-Null
    try {
        # --- the config parser, on fixtures
        $good = @'
# comment line

[[repo]]
name = "owner/one"

[[repo]]
name = "owner/two"
skip = true
note = "DMCA 451: gone"
'@
        Add-MirrorCheck $checks 'the parser reads [[repo]] tables, comments and blank lines' {
            $parsed = @(ConvertFrom-MirrorConfig $good)
            ($parsed.Count -eq 2) -and ($parsed[0].Name -eq 'owner/one') -and ($parsed[0].Skip -eq $false) -and
                ($parsed[1].Name -eq 'owner/two') -and ($parsed[1].Skip -eq $true) -and ($parsed[1].Note -eq 'DMCA 451: gone')
        }
        Add-MirrorCheck $checks 'an unknown key is an error naming the key' {
            Test-ParserThrows "[[repo]]`nname = `"a/b`"`ncolour = `"red`"" 'unknown key ''colour'''
        }
        Add-MirrorCheck $checks 'a key outside a [[repo]] table is an error' {
            Test-ParserThrows 'name = "a/b"' 'outside a \[\[repo\]\] table'
        }
        Add-MirrorCheck $checks 'a name that is not owner/repo is an error' {
            Test-ParserThrows "[[repo]]`nname = `"not-a-slug`"" 'is not owner/repo'
        }
        Add-MirrorCheck $checks 'a missing name is an error' {
            Test-ParserThrows "[[repo]]`nskip = true" 'has no ''name'''
        }
        Add-MirrorCheck $checks 'an unquoted string is an error' {
            Test-ParserThrows "[[repo]]`nname = a/b" 'must be a double-quoted string'
        }
        Add-MirrorCheck $checks 'a quoted skip is an error (it is a bare true/false)' {
            Test-ParserThrows "[[repo]]`nname = `"a/b`"`nskip = `"true`"" 'skip must be true or false'
        }
        Add-MirrorCheck $checks 'a duplicate repo is an error' {
            Test-ParserThrows "[[repo]]`nname = `"a/b`"`n`n[[repo]]`nname = `"a/b`"" 'more than once'
        }
        Add-MirrorCheck $checks 'only [[repo]] tables are supported' {
            Test-ParserThrows '[mirror]' 'only \[\[repo\]\] tables'
        }

        # --- the real config, the one a run would parse
        Add-MirrorCheck $checks 'the real config parses: 59 repos, 21 DMCA skips, 38 to mirror' {
            $entries = @(ConvertFrom-MirrorConfig ([IO.File]::ReadAllText($script:ConfigPath)))
            $skipped = @($entries | Where-Object { $_.Skip })
            $mirrored = @($entries | Where-Object { -not $_.Skip })
            $skippedNames = @($skipped | ForEach-Object { $_.Name })
            ($entries.Count -eq 59) -and ($skipped.Count -eq 21) -and ($mirrored.Count -eq 38) -and
                ($skippedNames -contains 'ivall/xcl') -and ($skippedNames -contains 'xcl-dev/xcl') -and
                (@($skipped | Where-Object { [string]::IsNullOrEmpty($_.Note) }).Count -eq 0)
        }

        # --- the status classifier, on the shapes gh prints
        $live = '{
  "full_name": "owner/repo",
  "default_branch": "main",
  "archived": false,
  "size": 12345,
  "private": false
}'
        $archived = '{"full_name":"owner/repo","default_branch":"main","archived":true,"size":1,"private":false}'
        $blocked = 'gh: Repository access blocked (HTTP 451) {"message":"Repository access blocked","block":{"reason":"dmca","created_at":"2026-12-01T18:53:40Z","html_url":"https://github.com/github/dmca/blob/master/2026/12/2026-12-01-take-two-6.md"}}'
        $gone = 'gh: Not Found (HTTP 404) {"message":"Not Found","documentation_url":"https://docs.github.com/rest/repos/repos#get-a-repository","status":"404"}'
        $other = 'gh: Server Error (HTTP 502)'
        Add-MirrorCheck $checks 'a live repo classifies as live' {
            (Get-ProbeStatus -Ok $true -Text $live) -eq 'live'
        }
        Add-MirrorCheck $checks 'archived = true classifies as archived' {
            (Get-ProbeStatus -Ok $true -Text $archived) -eq 'archived'
        }
        Add-MirrorCheck $checks 'GitHub''s 451 block JSON classifies as 451-dmca' {
            (Get-ProbeStatus -Ok $false -Text $blocked) -eq '451-dmca'
        }
        Add-MirrorCheck $checks 'a 404 classifies as 404' {
            (Get-ProbeStatus -Ok $false -Text $gone) -eq '404'
        }
        Add-MirrorCheck $checks 'a 403 classifies as 403' {
            (Get-ProbeStatus -Ok $false -Text 'gh: Forbidden (HTTP 403)') -eq '403'
        }
        Add-MirrorCheck $checks 'anything else classifies as error' {
            (Get-ProbeStatus -Ok $false -Text $other) -eq 'error'
        }
        Add-MirrorCheck $checks 'a bare 451 without the block JSON still classifies as 451-dmca' {
            (Get-ProbeStatus -Ok $false -Text 'gh: Repository access blocked (HTTP 451)') -eq '451-dmca'
        }
        Add-MirrorCheck $checks 'the probe JSON is read out of gh stdout' {
            $json = ConvertFrom-RepoJson $live
            ($null -ne $json) -and ($json.default_branch -eq 'main') -and ($json.size -eq 12345)
        }

        # --- the manifest line shape
        Add-MirrorCheck $checks 'a live manifest line has the documented keys and types' {
            $line = New-ManifestLine -CheckedAt '2026-12-09T13:07:48Z' -Slug 'owner/repo' -Status 'live' -DefaultBranch 'main' -Head ('a' * 40) -Size 12345 -Bundle $false
            (Test-ManifestLine $line) -and (-not $line.Contains("`n")) -and
                ($line -match '"checked_at":"2026-12-09T13:07:48Z"') -and
                ($line -match '"status":"live"') -and ($line -match '"bundle":false')
        }
        Add-MirrorCheck $checks 'a missing repo''s line keeps the shape: no branch, no head, no bundle' {
            $line = New-ManifestLine -CheckedAt '2026-12-09T13:07:48Z' -Slug 'owner/gone' -Status '404' -DefaultBranch '' -Head '' -Size 0 -Bundle $false
            (Test-ManifestLine $line) -and ($line -match '"status":"404"') -and ($line -match '"head":""')
        }
        Add-MirrorCheck $checks 'the manifest rejects a line with a missing key or an unknown status' {
            (-not (Test-ManifestLine '{"slug":"owner/repo"}')) -and
                (-not (Test-ManifestLine '{"checked_at":"2026-12-09T13:07:48Z","slug":"owner/repo","status":"weird","default_branch":"main","head":"","size":0,"bundle":false}'))
        }
        Add-MirrorCheck $checks 'a manifest line is appended to a file and reads back valid' {
            $path = Join-Path $temp 'manifest.jsonl'
            $line = New-ManifestLine -CheckedAt '2026-12-09T13:07:48Z' -Slug 'owner/repo' -Status 'archived' -DefaultBranch 'trunk' -Head ('0' * 40) -Size 7 -Bundle $true
            [IO.File]::AppendAllText($path, $line + "`n", [System.Text.UTF8Encoding]::new($false))
            $read = [IO.File]::ReadAllText($path).Trim()
            (Test-ManifestLine $read) -and ($read -match '"bundle":true')
        }

        # --- the README the run writes
        Add-MirrorCheck $checks 'README.txt says where it is, how to restore and that it is never committed' {
            $text = New-MirrorReadme
            ($text -match 'never committed') -and ($text -match 'git clone') -and
                ($text -match 'git bundle verify') -and ($text -match 'manifest.jsonl') -and
                ($text -match 'DMCA') -and ($text -match '2026-12-01')
        }

        # --- the destination guard: the mirror may not live in the repository
        Add-MirrorCheck $checks 'a destination inside the repository is refused' {
            (Test-IsInsidePath 'C:\work\repo' 'C:\work\repo\mirror') -and
                (Test-IsInsidePath 'C:\work\repo' 'C:\work\repo') -and
                (Test-IsInsidePath 'C:\work\repo\' 'C:\work\repo\mirror\x')
        }
        Add-MirrorCheck $checks 'a destination beside the repository is allowed' {
            (-not (Test-IsInsidePath 'C:\work\repo' 'C:\work\repo2')) -and
                (-not (Test-IsInsidePath 'C:\work\repo' 'D:\mirror\upstreams'))
        }
    } finally {
        if (Test-Path -LiteralPath $temp) {
            Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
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

# ------------------------------------------------------------------ the run ---

$repoRoot = Split-Path $PSScriptRoot -Parent
$script:ConfigPath = $Config
if ([string]::IsNullOrEmpty($script:ConfigPath)) {
    $script:ConfigPath = Join-Path $PSScriptRoot (Join-Path 'mirror' 'upstreams.toml')
}
if ($Limit -lt 0) { throw "-Limit must be 0 (all) or a positive number of repos, got $Limit" }

if ($SelfTest) {
    exit (Invoke-MirrorSelfTest)
}

if (-not (Test-Path -LiteralPath $script:ConfigPath -PathType Leaf)) {
    throw "config not found: $($script:ConfigPath) (pass -Config <path>; the default is scripts\mirror\upstreams.toml)"
}
$configText = [IO.File]::ReadAllText($script:ConfigPath)
try {
    $entries = @(ConvertFrom-MirrorConfig $configText)
} catch {
    throw "config $($script:ConfigPath): $($_.Exception.Message)"
}
if ($entries.Count -eq 0) { throw "config $($script:ConfigPath) lists no [[repo]] tables" }

$destFull = ''
if (-not [string]::IsNullOrEmpty($Dest)) {
    $destFull = [IO.Path]::GetFullPath($Dest)
    if (Test-IsInsidePath $repoRoot $destFull) {
        throw "-Dest $destFull is inside the repository ($repoRoot): the mirror holds other projects' code, must never be committed, and the asset policy forbids it there. Use a folder outside the tree, e.g. D:\mirror\upstreams."
    }
    if (Test-Path -LiteralPath $destFull -PathType Leaf) {
        throw "-Dest $destFull is a file, not a folder"
    }
} elseif (-not $DryRun) {
    throw '-Dest <folder outside the repository> is required (or pass -SelfTest / -DryRun)'
}

if ($DryRun) {
    $destDisplay = '<dest>'
    if (-not [string]::IsNullOrEmpty($destFull)) { $destDisplay = $destFull }
    Write-DryRun $entries $Limit $destDisplay
    exit 0
}

foreach ($tool in @('gh', 'git')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "$tool is not on PATH: the mirror needs it (git for clone/fetch/bundle, gh for the repos API)"
    }
}

$toCheck = @($entries | Where-Object { -not $_.Skip })
if ($Limit -gt 0 -and $toCheck.Count -gt $Limit) { $toCheck = @($toCheck | Select-Object -First $Limit) }
$skippedCount = @($entries | Where-Object { $_.Skip }).Count

New-Item -ItemType Directory -Force -Path $destFull | Out-Null
$manifestPath = Join-Path $destFull 'manifest.jsonl'
$readmePath = Join-Path $destFull 'README.txt'
$stamp = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
$utf8 = [System.Text.UTF8Encoding]::new($false)

$counts = @{ live = 0; archived = 0; '404' = 0; '451-dmca' = 0; '403' = 0; error = 0 }
$bundlesWritten = 0
$failures = 0
$index = 0

Write-Host "mirror: $($entries.Count) repos in $($script:ConfigPath); $($toCheck.Count) to check, $skippedCount skip"
Write-Host "dest:   $destFull"

foreach ($entry in $toCheck) {
    $index++
    $slug = $entry.Name
    $parts = $slug.Split('/')
    $owner = $parts[0]
    $name = $parts[1]
    $repoDir = Join-Path $destFull $owner
    $mirror = Join-Path $repoDir ($name + '.git')
    $bundlePath = Join-Path $repoDir ($name + '.bundle')
    Write-Host ("[{0}/{1}] {2}" -f $index, $toCheck.Count, $slug)

    $probe = Invoke-GhProbe $slug
    $status = Get-ProbeStatus -Ok $probe.Ok -Text $probe.Text
    $branch = ''
    $size = 0
    $head = ''
    $didBundle = $false
    $problem = ''

    if ($status -eq 'live' -or $status -eq 'archived') {
        $meta = ConvertFrom-RepoJson $probe.Text
        if ($null -eq $meta) {
            $status = 'error'
            $problem = 'probe said ok but gh printed no readable JSON'
        } else {
            if ($null -ne $meta.default_branch) { $branch = [string]$meta.default_branch }
            if ($null -ne $meta.size) { $size = [long]$meta.size }
            if (Test-Path -LiteralPath $mirror -PathType Container) {
                Write-Host "  fetch --prune"
                $sync = Invoke-Captured 'git' @('-C', $mirror, 'fetch', '--prune')
            } else {
                Write-Host "  clone --mirror"
                New-Item -ItemType Directory -Force -Path $repoDir | Out-Null
                $sync = Invoke-Captured 'git' @('clone', '--mirror', "https://github.com/$slug.git", $mirror)
            }
            if (-not $sync.Ok) {
                $status = 'error'
                $problem = $sync.Text
                $failures++
            } else {
                $rev = Invoke-Captured 'git' @('-C', $mirror, 'rev-parse', 'HEAD')
                if ($rev.Ok) {
                    $head = $rev.Text.Trim()
                } else {
                    $status = 'error'
                    $problem = "git rev-parse HEAD: $($rev.Text)"
                    $failures++
                }
            }
            if ($Bundles -and ($status -eq 'live' -or $status -eq 'archived')) {
                $made = Invoke-Captured 'git' @('-C', $mirror, 'bundle', 'create', $bundlePath, '--all')
                if ($made.Ok) {
                    $didBundle = $true
                    $bundlesWritten++
                } else {
                    $failures++
                    if ([string]::IsNullOrEmpty($problem)) { $problem = $made.Text }
                    Write-Warning "bundle failed: $bundlePath"
                }
            }
        }
    } elseif ($status -eq 'error' -or $status -eq '403') {
        $failures++
        $problem = $probe.Text
    } else {
        Write-Host "  gone ($status): recorded, not a failure"
    }

    $counts[$status] = $counts[$status] + 1
    $line = New-ManifestLine -CheckedAt $stamp -Slug $slug -Status $status -DefaultBranch $branch -Head $head -Size $size -Bundle $didBundle
    [IO.File]::AppendAllText($manifestPath, $line + "`n", $utf8)
    Write-Host "  $status ($(if ([string]::IsNullOrEmpty($head)) { 'no head' } else { $head.Substring(0, [Math]::Min(12, $head.Length)) }), $size KiB, bundle=$didBundle)"
    if (-not [string]::IsNullOrEmpty($problem)) {
        $firstLine = (@($problem -split "`r?`n") | Where-Object { $_.Trim().Length -gt 0 } | Select-Object -First 1)
        Write-Warning "  ${slug}: $firstLine"
    }
}

[IO.File]::WriteAllText($readmePath, (New-MirrorReadme $destFull), $utf8)

$missing = $counts['404'] + $counts['451-dmca']
Write-Host ''
Write-Host ("checked {0}: live {1}, archived {2}, 404 {3}, 451-dmca {4}, 403 {5}, error {6}; {7} skip; {8} bundles" -f `
        $toCheck.Count, $counts['live'], $counts['archived'], $counts['404'], $counts['451-dmca'], $counts['403'], $counts['error'], $skippedCount, $bundlesWritten)
Write-Host "manifest: $manifestPath"
Write-Host "readme:   $readmePath"
if ($failures -gt 0) {
    Write-Error "$failures repo(s) could not be mirrored or bundled; the manifest records what happened. Re-run later (a rate limit and a network error are both temporary)."
    exit 1
}
Write-Host 'mirror: ok (missing repos are recorded in the manifest, not a failure)'
exit 0
