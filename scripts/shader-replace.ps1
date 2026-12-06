# Compiles replacement shaders (<hash>.<stage>.hlsl) into a folder the layer reads
# (LARP_SHADER_REPLACE=<folder>), with the Windows SDK's dxc.
#
#   scripts\shader-replace.ps1 -Source <folder of .hlsl> [-Out <folder>] [-Only <hash>,<hash>] [-Jobs N]
#
# -Source  the HLSL: larp's `shaders\replace` or a working copy of it (GPL-3.0-or-later, by its
#          authors), or shaders of our own. Replacements are made from the title's programs, so
#          they stay outside this repository (docs/asset-policy.md): keep -Source and -Out
#          elsewhere, for example under %LOCALAPPDATA%\revictory.
# -Out     where the .dxil go (default %LOCALAPPDATA%\revictory\shader-replace); each file's
#          .views and .interface beside it are copied too (larp reads both).
# -Only    compile only these hashes (the rest of -Out is left as it is).
# -Jobs    how many compile at once (default: the logical processors).
#
# Each <hash>.<stage>.hlsl compiles with profile cs_6_6 / ps_6_6 / vs_6_6 / ms_6_6 by its stage,
# entry main, -HV 2021 -O3 -Qstrip_reflect (as larp builds them). A file whose .dxil is newer than its .hlsl (and its includes) is skipped.
param(
    [Parameter(Mandatory = $true)][string]$Source,
    [string]$Out = "$env:LOCALAPPDATA\revictory\shader-replace",
    [string[]]$Only,
    [int]$Jobs = [Environment]::ProcessorCount
)
$ErrorActionPreference = 'Stop'

$dxc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\dxc.exe" -ErrorAction SilentlyContinue |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (-not $dxc) { throw "dxc.exe not found under the Windows SDK (Windows Kits\10\bin\<version>\x64)" }
New-Item -ItemType Directory -Force $Out | Out-Null

$profiles = @{ compute = 'cs_6_6'; pixel = 'ps_6_6'; vertex = 'vs_6_6'; mesh = 'ms_6_6' }
$includes = Get-ChildItem $Source -Filter '*.hlsli' | Measure-Object LastWriteTime -Maximum
$newestInclude = if ($includes.Count) { $includes.Maximum } else { [datetime]::MinValue }

$work = foreach ($f in Get-ChildItem $Source -Filter '*.hlsl') {
    if ($f.Name -notmatch '^([0-9a-f]{16})\.(compute|pixel|vertex|mesh)\.hlsl$') { continue }
    $hash, $stage = $Matches[1], $Matches[2]
    if ($Only -and $Only -notcontains $hash) { continue }
    $dxil = Join-Path $Out "$hash.$stage.dxil"
    $views = Join-Path $Source "$hash.$stage.views"
    if (Test-Path $views) { Copy-Item $views $Out -Force }
    $interface = Join-Path $Source "$hash.$stage.interface"
    if (Test-Path $interface) { Copy-Item $interface $Out -Force }
    if ((Test-Path $dxil) -and (Get-Item $dxil).LastWriteTime -gt $f.LastWriteTime -and (Get-Item $dxil).LastWriteTime -gt $newestInclude) { continue }
    [pscustomobject]@{ Hlsl = $f.FullName; Dxil = $dxil; Profile = $profiles[$stage] }
}
if (-not $work) { Write-Host "nothing to compile (all up to date) -> $Out"; return }
Write-Host "compiling $(@($work).Count) shaders with $($dxc.FullName), $Jobs at a time -> $Out"

$failed = [System.Collections.Concurrent.ConcurrentBag[string]]::new()
$queue = [System.Collections.Queue]::Synchronized([System.Collections.Queue]::new(@($work)))
$running = @()
while ($queue.Count -gt 0 -or $running.Count -gt 0) {
    while ($running.Count -lt $Jobs -and $queue.Count -gt 0) {
        $w = $queue.Dequeue()
        $args = @('-nologo', '-T', $w.Profile, '-E', 'main', '-HV', '2021', '-O3', '-Qstrip_reflect', '-I', $Source, $w.Hlsl, '-Fo', $w.Dxil)
        $p = Start-Process $dxc.FullName -ArgumentList $args -NoNewWindow -PassThru -RedirectStandardError "$($w.Dxil).err"
        # (the handle taken now, or ExitCode reads empty once the process ended)
        $null = $p.Handle
        $running += [pscustomobject]@{ P = $p; W = $w }
    }
    Start-Sleep -Milliseconds 100
    $done = $running | Where-Object { $_.P.HasExited }
    foreach ($d in $done) {
        $err = "$($d.W.Dxil).err"
        if ($d.P.ExitCode -ne 0) {
            $failed.Add("$(Split-Path $d.W.Hlsl -Leaf): $((Get-Content $err -TotalCount 3) -join ' | ')")
        } else {
            Remove-Item $err -ErrorAction SilentlyContinue
        }
    }
    $running = @($running | Where-Object { -not $_.P.HasExited })
}
$ok = @($work).Count - $failed.Count
Write-Host "compiled $ok of $(@($work).Count) -> $Out"
foreach ($f in $failed) { Write-Warning $f }
Write-Host "use it: set LARP_SHADER_REPLACE=$Out"
