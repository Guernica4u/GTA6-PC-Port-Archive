# Autonomous, resumable regression runner for the stand-in title.
#
# The "stand-in title" is the repository's own fake title: the HLE probe plus
# the synthetic shader corpus (crates/victory-shader/tests/shader_corpus.rs),
# so a full regression pass runs on any machine, with no game files and no GPU.
# Two opt-in steps use real hardware: -Game <title.exe> runs the game through
# scripts\play.ps1, -Capture <recorded capture folder> replays a capture with
# `victory replay` and traces the pixel under a point (an offline pixel
# compare against the picture the capture recorded).
#
# Each step is a process with a timeout (Start-Process + Wait-Process, killed
# on timeout). Per-step status, duration and the tail of the output go into a
# state JSON after every step, so a long run that is interrupted is resumed
# with -Resume instead of started over:
#
#   scripts\autotest.ps1
#   scripts\autotest.ps1 -Resume
#   scripts\autotest.ps1 -KeepGoing
#   scripts\autotest.ps1 -Game D:\Games\GTAVI\Game\game_scarlett_master.exe
#   scripts\autotest.ps1 -Capture D:\victory-captures\capture-1
#   scripts\autotest.ps1 -SelfTest
#
# -Resume skips a step the state file records as ok and re-runs the failed and
# not-run ones. Without -KeepGoing the run stops at the first required step
# that fails; the remaining steps are recorded as not-run. The two opt-in
# steps (game smoke, capture replay) are recorded but do not fail the run:
# they need a working title/GPU and are informational in a regression pass.
# The exit code is non-zero when a required step failed.
#
# -SelfTest is offline and never invokes cargo: it checks the step table
# against the repository and drives the state machine (resume, keep-going,
# timeout classification, skipped opt-in steps) with a fake executor.
param(
    [string]$Root,
    [string]$StateFile,
    [switch]$Resume,
    [switch]$KeepGoing,
    [int]$TimeoutMin = 0,
    [string]$Game,
    [string]$Capture,
    [switch]$SelfTest
)

$ErrorActionPreference = 'Continue'

# ------------------------------------------------------------------ the steps ---
# One step: a name, the command line, a timeout in minutes, whether it needs
# -Game or -Capture, and whether a failure is allowed (the opt-in steps are).
# The required commands are exactly the repository's regression gates, and
# -SelfTest checks them against the tree.

function New-Step([string]$Name, [string]$Exe, [string[]]$Arguments, [int]$TimeoutMin, [bool]$NeedsGame, [bool]$NeedsCapture, [bool]$AllowFailure) {
    return [PSCustomObject]@{
        Name         = $Name
        Exe          = $Exe
        Arguments    = $Arguments
        TimeoutMin   = $TimeoutMin
        NeedsGame    = $NeedsGame
        NeedsCapture = $NeedsCapture
        AllowFailure = $AllowFailure
    }
}

function Get-StepTable([string]$RootPath, [string]$GamePath, [string]$CapturePath) {
    $steps = [System.Collections.Generic.List[object]]::new()
    $steps.Add((New-Step 'build victory' 'cargo' @('build', '-p', 'victory') 30 $false $false $false))
    $steps.Add((New-Step 'xtask tests' 'cargo' @('test', '-p', 'xtask') 30 $false $false $false))
    $steps.Add((New-Step 'shader corpus' 'cargo' @('test', '-p', 'victory-shader', '--test', 'shader_corpus') 20 $false $false $false))
    $steps.Add((New-Step 'formats bcpack' 'cargo' @('test', '-p', 'victory-formats', '--lib', 'bcpack') 15 $false $false $false))
    $steps.Add((New-Step 'gpu lib' 'cargo' @('test', '-p', 'victory-gpu', '--lib') 30 $false $false $false))
    $steps.Add((New-Step 'hle lib' 'cargo' @('test', '-p', 'victory-hle', '--lib') 30 $false $false $false))
    $steps.Add((New-Step 'switches' 'cargo' @('xtask', 'switches') 10 $false $false $false))
    $steps.Add((New-Step 'policy' 'cargo' @('xtask', 'policy') 10 $false $false $false))

    # The opt-in hardware steps. The game runs through scripts\play.ps1 with
    # the debug victory.exe the first step builds; the capture is replayed by
    # the same binary (`victory replay <folder> --image <png> --pixel x,y`).
    $psExe = 'powershell'
    if (Get-Command 'pwsh' -ErrorAction SilentlyContinue) { $psExe = 'pwsh' }
    $play = Join-Path $RootPath (Join-Path 'scripts' 'play.ps1')
    $victory = Join-Path $RootPath (Join-Path 'target\debug' 'victory.exe')
    $playArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $play, '-Exe', [string]$GamePath, '-Victory', $victory, '-Log', '-NoAutoWarm')
    $steps.Add((New-Step 'game smoke' $psExe $playArgs 20 $true $false $true))

    $image = Join-Path $RootPath (Join-Path 'target' 'autotest-replay.png')
    $replayArgs = @('replay', [string]$CapturePath, '--image', $image, '--pixel', '640,360')
    $steps.Add((New-Step 'capture replay' $victory $replayArgs 15 $false $true $true))

    return $steps
}

# One argument list as Start-Process (and the log) wants it: an argument with
# spaces or quotes is wrapped in double quotes, quotes escaped for CommandLineToArgvW.
function Format-ArgList([string[]]$Arguments) {
    $parts = @()
    foreach ($one in $Arguments) {
        $arg = [string]$one
        if ($arg.Length -eq 0) {
            $parts += '""'
        } elseif ($arg -match '[\s"]') {
            $parts += '"' + ($arg -replace '"', '\"') + '"'
        } else {
            $parts += $arg
        }
    }
    return ($parts -join ' ')
}

function Format-StepCommand([object]$Step) {
    return ([string]$Step.Exe) + ' ' + (Format-ArgList $Step.Arguments)
}

# --------------------------------------------------------------- the process ---
# The real executor: Start-Process -PassThru, Wait-Process -Timeout, kill on
# timeout (taskkill /T so a game or a rustc child does not outlive its step).

function Read-Tail([string]$OutFile, [string]$ErrFile, [int]$Lines) {
    $text = ''
    if (Test-Path -LiteralPath $OutFile) { $text = [string][IO.File]::ReadAllText($OutFile) }
    if (Test-Path -LiteralPath $ErrFile) {
        $err = [string][IO.File]::ReadAllText($ErrFile)
        if ($err.Length -gt 0) {
            if ($text.Length -gt 0) { $text = $text + "`n" }
            $text = $text + $err
        }
    }
    if ($text.Length -eq 0) { return '' }
    $clean = @(($text -split "`r?`n") | ForEach-Object {
            $line = $_.TrimEnd()
            if ($line.Length -gt 500) { $line = $line.Substring(0, 500) + '...' }
            $line
        } | Where-Object { $_.Length -gt 0 })
    return ((@($clean) | Select-Object -Last $Lines) -join "`n")
}

function Invoke-StepProcess([object]$Step, [string]$RootPath, [int]$TimeoutMinutes) {
    $outFile = [IO.Path]::GetTempFileName()
    $errFile = [IO.Path]::GetTempFileName()
    $seconds = [int]$TimeoutMinutes * 60
    if ($seconds -lt 30) { $seconds = 30 }
    $started = Get-Date
    $timedOut = $false
    $exitCode = $null
    $launchError = ''
    $process = $null
    try {
        $process = Start-Process -FilePath $Step.Exe -ArgumentList (Format-ArgList $Step.Arguments) `
            -WorkingDirectory $RootPath -NoNewWindow -PassThru `
            -RedirectStandardOutput $outFile -RedirectStandardError $errFile
    } catch {
        $launchError = "could not start '$($Step.Exe)': $($_.Exception.Message)"
    }
    try {
        if ($null -ne $process) {
            Wait-Process -Id $process.Id -Timeout $seconds -ErrorAction SilentlyContinue
            if ($process.HasExited) {
                try { $exitCode = $process.ExitCode } catch { $exitCode = $null }
            } else {
                $timedOut = $true
                try {
                    & taskkill /PID $process.Id /T /F 2>$null | Out-Null
                } catch {
                    # taskkill missing: at least stop the step itself
                }
                try { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue } catch { }
            }
        }
    } finally {
        $duration = ((Get-Date) - $started).TotalSeconds
        $tail = Read-Tail $outFile $errFile 40
        Remove-Item -LiteralPath $outFile -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue
    }
    if ($launchError.Length -gt 0) {
        return @{ Status = 'failed'; ExitCode = $null; DurationSec = $duration; Tail = $launchError }
    }
    if ($timedOut) {
        return @{ Status = 'timeout'; ExitCode = $exitCode; DurationSec = $duration; Tail = $tail }
    }
    if ($null -ne $exitCode -and $exitCode -eq 0) {
        return @{ Status = 'ok'; ExitCode = 0; DurationSec = $duration; Tail = $tail }
    }
    return @{ Status = 'failed'; ExitCode = $exitCode; DurationSec = $duration; Tail = $tail }
}

# --------------------------------------------------------------- the state ---

function Save-RunState([string]$Path, [object]$Run) {
    $dir = Split-Path -Path $Path -Parent
    if (-not [string]::IsNullOrEmpty($dir) -and -not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }
    $json = ConvertTo-Json -InputObject $Run -Depth 8
    [IO.File]::WriteAllText($Path, $json + "`n", [System.Text.UTF8Encoding]::new($false))
}

function Read-PriorStatuses([string]$Path) {
    $prior = @{}
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $prior }
    try {
        $old = [IO.File]::ReadAllText($Path) | ConvertFrom-Json
        foreach ($one in @($old.steps)) {
            if ($null -ne $one -and $null -ne $one.name) {
                $prior[[string]$one.name] = [string]$one.status
            }
        }
    } catch {
        return @{}
    }
    return $prior
}

# ------------------------------------------------------------- the runner ---
# The state machine, with the executor injected: the real run passes
# Invoke-StepProcess, -SelfTest passes a fake one. Returns the exit code, the
# per-step results and whether the run stopped early.

function Invoke-Runner {
    param(
        [object[]]$Steps,
        [string]$StatePath,
        [bool]$ResumeRun,
        [bool]$KeepGoingAll,
        [bool]$HaveGame,
        [bool]$HaveCapture,
        [scriptblock]$Executor,
        [int]$TimeoutOverrideMin,
        [string]$RootPath,
        [string]$GamePath,
        [string]$CapturePath,
        [bool]$Quiet
    )
    $prior = @{}
    if ($ResumeRun) { $prior = Read-PriorStatuses $StatePath }

    $run = [ordered]@{
        version    = 1
        root       = $RootPath
        started_at = (Get-Date).ToUniversalTime().ToString('o')
        updated_at = ''
        game       = $GamePath
        capture    = $CapturePath
        steps      = @()
    }
    Save-RunState $StatePath $run

    $results = [System.Collections.Generic.List[object]]::new()
    $stopped = $false
    $failureCount = 0
    $index = 0
    foreach ($step in $Steps) {
        $index++
        if ($stopped) {
            $results.Add([ordered]@{
                    name            = $step.Name
                    command         = (Format-StepCommand $step)
                    status          = 'not-run'
                    exit_code       = $null
                    duration_s      = 0
                    started_at      = $null
                    resumed         = $false
                    allowed_failure = $step.AllowFailure
                    tail            = 'the run stopped after an earlier required step failed'
                })
            $run.steps = @($results)
            $run.updated_at = (Get-Date).ToUniversalTime().ToString('o')
            Save-RunState $StatePath $run
            continue
        }

        # Not applicable to this run: recorded, not a failure.
        $missing = ''
        if ($step.NeedsGame -and -not $HaveGame) { $missing = 'needs -Game <title.exe>' }
        if ($step.NeedsCapture -and -not $HaveCapture) { $missing = 'needs -Capture <folder>' }
        if ($missing.Length -gt 0) {
            $results.Add([ordered]@{
                    name            = $step.Name
                    command         = (Format-StepCommand $step)
                    status          = 'skipped'
                    exit_code       = $null
                    duration_s      = 0
                    started_at      = $null
                    resumed         = $false
                    allowed_failure = $step.AllowFailure
                    tail            = $missing
                })
            if (-not $Quiet) { Write-Host ("[{0}/{1}] {2}: skipped ({3})" -f $index, $Steps.Count, $step.Name, $missing) }
            $run.steps = @($results)
            $run.updated_at = (Get-Date).ToUniversalTime().ToString('o')
            Save-RunState $StatePath $run
            continue
        }

        # -Resume: a step the state file records as ok is not run again.
        if ($ResumeRun -and $prior.ContainsKey($step.Name) -and $prior[$step.Name] -eq 'ok') {
            $results.Add([ordered]@{
                    name            = $step.Name
                    command         = (Format-StepCommand $step)
                    status          = 'ok'
                    exit_code       = 0
                    duration_s      = 0
                    started_at      = $null
                    resumed         = $true
                    allowed_failure = $step.AllowFailure
                    tail            = 'resumed: the state file records this step as ok'
                })
            if (-not $Quiet) { Write-Host ("[{0}/{1}] {2}: resumed (ok in {3})" -f $index, $Steps.Count, $step.Name, $StatePath) }
            $run.steps = @($results)
            $run.updated_at = (Get-Date).ToUniversalTime().ToString('o')
            Save-RunState $StatePath $run
            continue
        }

        $timeoutMin = $step.TimeoutMin
        if ($TimeoutOverrideMin -gt 0) { $timeoutMin = $TimeoutOverrideMin }
        if (-not $Quiet) { Write-Host ("[{0}/{1}] {2}: {3}" -f $index, $Steps.Count, $step.Name, (Format-StepCommand $step)) }
        $stepStarted = (Get-Date).ToUniversalTime().ToString('o')
        $outcome = & $Executor $step $RootPath $timeoutMin
        $status = [string]$outcome.Status
        if ($status -ne 'ok' -and $status -ne 'failed' -and $status -ne 'timeout') { $status = 'failed' }
        $result = [ordered]@{
            name            = $step.Name
            command         = (Format-StepCommand $step)
            status          = $status
            exit_code       = $outcome.ExitCode
            duration_s      = [math]::Round([double]$outcome.DurationSec, 1)
            started_at      = $stepStarted
            resumed         = $false
            allowed_failure = $step.AllowFailure
            tail            = [string]$outcome.Tail
        }
        $results.Add($result)
        $run.steps = @($results)
        $run.updated_at = (Get-Date).ToUniversalTime().ToString('o')
        Save-RunState $StatePath $run

        $note = ''
        if ($status -eq 'timeout') { $note = ' (timeout)' }
        elseif ($status -eq 'failed') { $note = " (exit $($result.exit_code))" }
        $allowed = ''
        if ($status -ne 'ok' -and $step.AllowFailure) { $allowed = ', allowed (opt-in step)' }
        if (-not $Quiet) { Write-Host ("  {0} in {1}s{2}{3}" -f $status, $result.duration_s, $note, $allowed) }

        if ($status -ne 'ok') {
            if ($step.AllowFailure) {
                # recorded, not fatal
            } else {
                $failureCount++
                if (-not $KeepGoingAll) { $stopped = $true }
            }
        }
    }

    $run.updated_at = (Get-Date).ToUniversalTime().ToString('o')
    $run.steps = @($results)
    Save-RunState $StatePath $run

    $code = 0
    if ($failureCount -gt 0) { $code = 1 }
    return @{ ExitCode = $code; Results = $results; Stopped = $stopped; FailureCount = $failureCount }
}

# ------------------------------------------------------------- the summary ---

function Get-StatusText([object]$Result) {
    $status = [string]$Result.status
    if ($status -eq 'ok' -and [bool]$Result.resumed) { return 'resumed' }
    if ($status -eq 'failed' -and [bool]$Result.allowed_failure) { return 'failed*' }
    if ($status -eq 'timeout' -and [bool]$Result.allowed_failure) { return 'timeout*' }
    return $status
}

function Write-RunSummary([object[]]$Results) {
    Write-Host ''
    Write-Host ('{0,-16} {1,-10} {2,8} {3,6}' -f 'step', 'status', 'time', 'exit')
    Write-Host ('{0,-16} {1,-10} {2,8} {3,6}' -f ('-' * 16), ('-' * 10), ('-' * 8), ('-' * 6))
    $counts = @{ ok = 0; failed = 0; timeout = 0; skipped = 0; 'not-run' = 0 }
    foreach ($one in $Results) {
        $text = Get-StatusText $one
        $time = ''
        if ($null -ne $one.duration_s) { $time = (([double]$one.duration_s).ToString('0.0') + 's') }
        $exit = '-'
        if ($null -ne $one.exit_code) { $exit = [string]$one.exit_code }
        Write-Host ('{0,-16} {1,-10} {2,8} {3,6}' -f $one.name, $text, $time, $exit)
        if ($counts.ContainsKey([string]$one.status)) { $counts[[string]$one.status] = $counts[[string]$one.status] + 1 }
    }
    Write-Host ''
    Write-Host ("steps: {0} ok, {1} failed, {2} timeout, {3} skipped, {4} not-run (* = opt-in step, recorded not fatal)" -f `
            $counts['ok'], $counts['failed'], $counts['timeout'], $counts['skipped'], $counts['not-run'])
    $anyFailure = $false
    foreach ($one in $Results) {
        if ($one.status -eq 'ok' -or $one.status -eq 'skipped' -or $one.status -eq 'not-run') { continue }
        $anyFailure = $true
        $label = Get-StatusText $one
        Write-Host ''
        Write-Host "--- $($one.name) $label, the last lines:"
        $tail = [string]$one.tail
        if ($tail.Length -eq 0) { $tail = '(no output was captured)' }
        foreach ($line in ($tail -split "`r?`n")) { Write-Host "  $line" }
    }
    if ($anyFailure) { Write-Host '' }
}

# ---------------------------------------------------------------- -SelfTest ---

function Add-AutoCheck([System.Collections.Generic.List[object]]$Checks, [string]$Name, [scriptblock]$Body) {
    try {
        $ok = [bool](& $Body)
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $ok; Error = $null })
    } catch {
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $false; Error = $_.Exception.Message })
    }
}

function Invoke-AutoTestSelfTest([string]$RootPath, [object[]]$Steps) {
    $checks = [System.Collections.Generic.List[object]]::new()
    $temp = Join-Path ([IO.Path]::GetTempPath()) ('revictory-autotest-selftest-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $temp | Out-Null
    $script:fakePlan = @{}
    $script:fakeCalls = [System.Collections.Generic.List[string]]::new()
    $fakeExecutor = {
        param($Step, $RootPath, $TimeoutMinutes)
        $script:fakeCalls.Add([string]$Step.Name)
        if ($script:fakePlan.ContainsKey([string]$Step.Name)) {
            return $script:fakePlan[[string]$Step.Name]
        }
        return @{ Status = 'ok'; ExitCode = 0; DurationSec = 0.01; Tail = "fake ok: $($Step.Name)" }
    }
    $fakeGame = 'X:\fake\title.exe'
    $fakeCapture = 'X:\fake\capture'
    try {
        # --- the step table, against the repository
        Add-AutoCheck $checks 'the step table has the required cargo/xtask commands' {
            $commands = @($Steps | ForEach-Object { Format-StepCommand $_ })
            $expected = @(
                'cargo build -p victory',
                'cargo test -p xtask',
                'cargo test -p victory-shader --test shader_corpus',
                'cargo test -p victory-formats --lib bcpack',
                'cargo test -p victory-gpu --lib',
                'cargo test -p victory-hle --lib',
                'cargo xtask switches',
                'cargo xtask policy'
            )
            $missing = @($expected | Where-Object { $commands -notcontains $_ })
            ($missing.Count -eq 0) -and ($commands.Count -eq 10)
        }
        Add-AutoCheck $checks 'every step has a positive timeout and a unique name' {
            $names = @($Steps | ForEach-Object { $_.Name })
            ($Steps.Count -eq 10) -and (@($Steps | Where-Object { $_.TimeoutMin -le 0 }).Count -eq 0) -and
                (@($names | Select-Object -Unique).Count -eq $names.Count)
        }
        Add-AutoCheck $checks 'the opt-in steps need -Game / -Capture and are allowed to fail' {
            $game = @($Steps | Where-Object { $_.NeedsGame })
            $capture = @($Steps | Where-Object { $_.NeedsCapture })
            ($game.Count -eq 1) -and ($capture.Count -eq 1) -and
                ($game[0].AllowFailure -eq $true) -and ($capture[0].AllowFailure -eq $true) -and
                ($game[0].Name -like '*game*') -and ($capture[0].Name -like '*capture*')
        }
        Add-AutoCheck $checks 'the required steps are not allowed to fail' {
            @($Steps | Where-Object { -not $_.NeedsGame -and -not $_.NeedsCapture -and $_.AllowFailure }).Count -eq 0
        }
        Add-AutoCheck $checks 'the commands the table names exist in this tree' {
            $main = [IO.File]::ReadAllText((Join-Path $RootPath 'xtask\src\main.rs'))
            $replay = [IO.File]::ReadAllText((Join-Path $RootPath 'apps\victory\src\replay.rs'))
            (Test-Path -LiteralPath (Join-Path $RootPath 'crates\victory-shader\tests\shader_corpus.rs')) -and
                (Test-Path -LiteralPath (Join-Path $RootPath 'crates\victory-formats\src\bcpack.rs')) -and
                (Test-Path -LiteralPath (Join-Path $RootPath 'scripts\play.ps1')) -and
                ($main -match 'Switches') -and ($main -match 'Policy') -and
                ($replay -match '--image') -and ($replay -match '--pixel')
        }
        Add-AutoCheck $checks 'the replay step uses the --image and --pixel flags the CLI has' {
            $capture = @($Steps | Where-Object { $_.NeedsCapture })[0]
            $args = @($capture.Arguments)
            ($args -contains 'replay') -and ($args -contains '--image') -and ($args -contains '--pixel') -and
                ($args -contains $fakeCapture) -and ($capture.Exe -like '*victory.exe')
        }
        Add-AutoCheck $checks 'the game step runs scripts/play.ps1 with -Game and the built victory.exe' {
            $game = @($Steps | Where-Object { $_.NeedsGame })[0]
            $args = @($game.Arguments)
            ($args -contains '-File') -and ($args -contains (Join-Path $RootPath 'scripts\play.ps1')) -and
                ($args -contains '-Exe') -and ($args -contains $fakeGame) -and ($args -contains '-Victory')
        }

        # --- the state machine, with the fake executor
        Add-AutoCheck $checks 'a fresh passing run exits 0 and records every step ok' {
            $script:fakePlan = @{}
            $script:fakeCalls.Clear()
            $state = Join-Path $temp 'fresh.json'
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $false -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            $json = [IO.File]::ReadAllText($state) | ConvertFrom-Json
            $required = @($result.Results | Where-Object { $_.status -eq 'ok' })
            ($result.ExitCode -eq 0) -and ($required.Count -eq 8) -and
                (@($result.Results | Where-Object { $_.status -eq 'skipped' }).Count -eq 2) -and
                ($json.steps.Count -eq 10)
        }
        Add-AutoCheck $checks 'the state JSON keeps status, duration and output tail per step' {
            $state = Join-Path $temp 'fresh.json'
            $json = [IO.File]::ReadAllText($state) | ConvertFrom-Json
            $first = @($json.steps)[0]
            ($first.name -eq 'build victory') -and ($first.status -eq 'ok') -and
                ($first.tail -match 'fake ok') -and ($null -ne $first.duration_s) -and
                ($first.command -eq 'cargo build -p victory')
        }
        Add-AutoCheck $checks 'a required failure stops the run without -KeepGoing' {
            $script:fakePlan = @{ 'xtask tests' = @{ Status = 'failed'; ExitCode = 3; DurationSec = 0.5; Tail = 'test failed' } }
            $script:fakeCalls.Clear()
            $state = Join-Path $temp 'stop.json'
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $false -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            ($result.ExitCode -eq 1) -and ($result.Stopped -eq $true) -and
                ($script:fakeCalls.Count -eq 2) -and
                (@($result.Results | Where-Object { $_.status -eq 'not-run' }).Count -eq 8) -and
                (@($result.Results | Where-Object { $_.status -eq 'failed' }).Count -eq 1)
        }
        Add-AutoCheck $checks '-KeepGoing runs the steps after a failure' {
            $script:fakePlan = @{ 'xtask tests' = @{ Status = 'failed'; ExitCode = 2; DurationSec = 0.5; Tail = 'x' } }
            $script:fakeCalls.Clear()
            $state = Join-Path $temp 'keepgoing.json'
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $false -KeepGoingAll $true `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            ($result.ExitCode -eq 1) -and ($script:fakeCalls.Count -eq 8) -and
                (@($result.Results | Where-Object { $_.status -eq 'failed' }).Count -eq 1) -and
                (@($result.Results | Where-Object { $_.status -eq 'ok' }).Count -eq 7) -and
                (@($result.Results | Where-Object { $_.status -eq 'not-run' }).Count -eq 0)
        }
        Add-AutoCheck $checks 'a timeout is classified as timeout and fails a required step' {
            $script:fakePlan = @{ 'build victory' = @{ Status = 'timeout'; ExitCode = $null; DurationSec = 90; Tail = 'killed after 90 s' } }
            $script:fakeCalls.Clear()
            $state = Join-Path $temp 'timeout.json'
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $false -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            $first = @($result.Results)[0]
            ($result.ExitCode -eq 1) -and ($first.status -eq 'timeout') -and ($first.duration_s -eq 90)
        }
        Add-AutoCheck $checks 'an allowed failure (the opt-in replay step) does not fail the run' {
            $script:fakePlan = @{ 'capture replay' = @{ Status = 'failed'; ExitCode = 1; DurationSec = 2; Tail = 'PSNR low' } }
            $script:fakeCalls.Clear()
            $state = Join-Path $temp 'allowed.json'
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $false -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $true -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath $fakeCapture -Quiet $true
            $replay = @($result.Results | Where-Object { $_.name -eq 'capture replay' })[0]
            ($result.ExitCode -eq 0) -and ($replay.status -eq 'failed') -and ($replay.allowed_failure -eq $true)
        }
        Add-AutoCheck $checks 'the opt-in steps run when -Game / -Capture are given' {
            $script:fakePlan = @{}
            $script:fakeCalls.Clear()
            $state = Join-Path $temp 'optin.json'
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $false -KeepGoingAll $false `
                -HaveGame $true -HaveCapture $true -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath $fakeGame -CapturePath $fakeCapture -Quiet $true
            $game = @($result.Results | Where-Object { $_.name -eq 'game smoke' })[0]
            $replay = @($result.Results | Where-Object { $_.name -eq 'capture replay' })[0]
            ($result.ExitCode -eq 0) -and ($game.status -eq 'ok') -and ($replay.status -eq 'ok') -and
                ($script:fakeCalls -contains 'game smoke') -and ($script:fakeCalls -contains 'capture replay')
        }

        # --- -Resume, from a prefilled state fixture
        Add-AutoCheck $checks '-Resume skips completed steps and re-runs the failed one' {
            $state = Join-Path $temp 'resume.json'
            $fixture = [ordered]@{
                version    = 1
                root       = $RootPath
                started_at = '2026-12-09T10:00:00Z'
                updated_at = '2026-12-09T10:05:00Z'
                game       = ''
                capture    = ''
                steps      = @(
                    [ordered]@{ name = 'build victory'; status = 'ok'; exit_code = 0; duration_s = 10; tail = 'old ok' },
                    [ordered]@{ name = 'xtask tests'; status = 'failed'; exit_code = 1; duration_s = 5; tail = 'old fail' },
                    [ordered]@{ name = 'shader corpus'; status = 'not-run'; exit_code = $null; duration_s = 0; tail = '' }
                )
            }
            Save-RunState $state $fixture
            $script:fakePlan = @{}
            $script:fakeCalls.Clear()
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $true -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            $first = @($result.Results)[0]
            ($result.ExitCode -eq 0) -and ($first.resumed -eq $true) -and
                ($script:fakeCalls -notcontains 'build victory') -and ($script:fakeCalls -contains 'xtask tests') -and
                (@($result.Results | Where-Object { $_.status -eq 'ok' }).Count -eq 8)
        }
        Add-AutoCheck $checks '-Resume with an all-ok state runs no step at all' {
            $state = Join-Path $temp 'resume-all.json'
            $all = @()
            foreach ($step in $Steps) {
                $all += [ordered]@{ name = $step.Name; status = 'ok'; exit_code = 0; duration_s = 1; tail = '' }
            }
            Save-RunState $state ([ordered]@{ version = 1; steps = $all; game = ''; capture = '' })
            $script:fakePlan = @{}
            $script:fakeCalls.Clear()
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $true -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            ($result.ExitCode -eq 0) -and ($script:fakeCalls.Count -eq 0) -and
                (@($result.Results | Where-Object { $_.resumed -eq $true }).Count -eq 8) -and
                (@($result.Results | Where-Object { $_.status -eq 'skipped' }).Count -eq 2)
        }
        Add-AutoCheck $checks 'a run without -Resume ignores a state file that says ok' {
            $state = Join-Path $temp 'resume-all.json'
            $script:fakePlan = @{}
            $script:fakeCalls.Clear()
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $false -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            ($result.ExitCode -eq 0) -and ($script:fakeCalls.Count -eq 8) -and
                (@($result.Results | Where-Object { $_.resumed -eq $true }).Count -eq 0)
        }
        Add-AutoCheck $checks 'a missing state file with -Resume starts a fresh run' {
            $state = Join-Path $temp 'never-written.json'
            $script:fakePlan = @{}
            $script:fakeCalls.Clear()
            $result = Invoke-Runner -Steps $Steps -StatePath $state -ResumeRun $true -KeepGoingAll $false `
                -HaveGame $false -HaveCapture $false -Executor $fakeExecutor -TimeoutOverrideMin 0 `
                -RootPath $RootPath -GamePath '' -CapturePath '' -Quiet $true
            ($result.ExitCode -eq 0) -and (Test-Path -LiteralPath $state) -and ($script:fakeCalls.Count -eq 8)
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

if ([string]::IsNullOrEmpty($Root)) {
    $Root = Split-Path $PSScriptRoot -Parent
}
$Root = [IO.Path]::GetFullPath($Root)
if (-not (Test-Path -LiteralPath $Root -PathType Container)) {
    throw "-Root $Root is not a folder (the default is the repository root, two levels above scripts\)"
}
if ([string]::IsNullOrEmpty($StateFile)) {
    $StateFile = Join-Path $Root (Join-Path 'target' 'autotest-state.json')
} else {
    $StateFile = [IO.Path]::GetFullPath($StateFile)
}
if ($TimeoutMin -lt 0) { throw "-TimeoutMin must be 0 (each step's own timeout) or positive, got $TimeoutMin" }
if (-not [string]::IsNullOrEmpty($Game) -and -not (Test-Path -LiteralPath $Game -PathType Leaf)) {
    throw "-Game $Game does not exist (it is your own copy of the title's executable)"
}
if (-not [string]::IsNullOrEmpty($Capture) -and -not (Test-Path -LiteralPath $Capture)) {
    throw "-Capture $Capture does not exist (it is a folder VICTORY_RECORD wrote, or one of its captures)"
}
if ($SelfTest) {
    # The table is checked with the fake paths -SelfTest's fixtures expect: no
    # cargo, no title, no capture is touched.
    $steps = @(Get-StepTable $Root 'X:\fake\title.exe' 'X:\fake\capture')
    exit (Invoke-AutoTestSelfTest $Root $steps)
}
$steps = @(Get-StepTable $Root $Game $Capture)

$haveGame = $false
if (-not [string]::IsNullOrEmpty($Game)) { $haveGame = $true }
$haveCapture = $false
if (-not [string]::IsNullOrEmpty($Capture)) { $haveCapture = $true }

Write-Host "autotest: $($steps.Count) steps; root $Root"
Write-Host "state:    $StateFile"
$mode = 'fresh'
if ($Resume) { $mode = 'resume' }
$afterFailure = 'stop'
if ($KeepGoing) { $afterFailure = 'keep going' }
Write-Host "mode:     $mode; after a failure: $afterFailure"
if ($haveGame) { Write-Host "game:     $Game" }
if ($haveCapture) { Write-Host "capture:  $Capture (replay pixel compare)" }
Write-Host ''

$executor = {
    param($Step, $RootPath, $TimeoutMinutes)
    return (Invoke-StepProcess -Step $Step -RootPath $RootPath -TimeoutMinutes $TimeoutMinutes)
}
$result = Invoke-Runner -Steps $steps -StatePath $StateFile -ResumeRun ([bool]$Resume) -KeepGoingAll ([bool]$KeepGoing) `
    -HaveGame $haveGame -HaveCapture $haveCapture -Executor $executor -TimeoutOverrideMin $TimeoutMin `
    -RootPath $Root -GamePath $Game -CapturePath $Capture

Write-RunSummary $result.Results
Write-Host "state: $StateFile"
if ($result.ExitCode -ne 0) {
    Write-Host "autotest: $($result.FailureCount) required step(s) failed"
} else {
    Write-Host 'autotest: ok'
}
exit $result.ExitCode
