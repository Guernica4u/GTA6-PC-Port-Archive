# Statistics of a benchmark run's frames (frames.txt: microseconds between presents, one a line), over
# its last `-Seconds` seconds: average fps, 1% and 0.1% lows (the average of the slowest 1% and 0.1% of
# frames, as fps), percentiles, the longest frame, and frames over 100 and 250 ms.
#
#   scripts\bench-stats.ps1 -Dir <run folder> [-Seconds 120] [-Label <name>] [-Csv <file>]
param(
    [Parameter(Mandatory)] [string] $Dir,
    [int] $Seconds = 120,
    [string] $Label = (Split-Path -Leaf $Dir),
    [string] $Csv = ''
)
$ErrorActionPreference = 'Stop'
$all = [double[]](Get-Content (Join-Path $Dir 'frames.txt') | ForEach-Object { [double]$_ / 1000.0 })
# The last `Seconds` seconds.
$acc = 0.0; $from = $all.Count
for ($i = $all.Count - 1; $i -ge 0; $i--) { $acc += $all[$i]; $from = $i; if ($acc -ge $Seconds * 1000) { break } }
$ms = $all[$from..($all.Count - 1)]
$n = $ms.Count
$sorted = [double[]]($ms | Sort-Object)
$sum = ($ms | Measure-Object -Sum).Sum
function Pct($q) { $sorted[[math]::Min($n - 1, [int][math]::Floor($q * ($n - 1)))] }
$w1 = $sorted[([math]::Max(0, $n - [math]::Max(1, [int]($n * 0.01))))..($n - 1)]
$w01 = $sorted[([math]::Max(0, $n - [math]::Max(1, [int]($n * 0.001))))..($n - 1)]
$stats = [ordered]@{
    label     = $Label
    frames    = $n
    seconds   = [math]::Round($sum / 1000.0, 1)
    avg_fps   = [math]::Round($n / ($sum / 1000.0), 2)
    low1_fps  = [math]::Round(1000.0 / (($w1 | Measure-Object -Average).Average), 2)
    low01_fps = [math]::Round(1000.0 / (($w01 | Measure-Object -Average).Average), 2)
    p50_ms    = [math]::Round((Pct 0.5), 1)
    p99_ms    = [math]::Round((Pct 0.99), 1)
    p999_ms   = [math]::Round((Pct 0.999), 1)
    max_ms    = [math]::Round($sorted[-1], 1)
    over100   = @($ms | Where-Object { $_ -gt 100 }).Count
    over250   = @($ms | Where-Object { $_ -gt 250 }).Count
    hitch_s   = [math]::Round((($ms | Where-Object { $_ -gt 50 } | Measure-Object -Sum).Sum) / 1000.0, 2)
}
$text = $stats.GetEnumerator() | ForEach-Object { "{0,-10} {1}" -f $_.Key, $_.Value }
$text | Set-Content (Join-Path $Dir 'stats.txt')
if ($Csv) {
    if (-not (Test-Path $Csv)) { ($stats.Keys -join ',') | Set-Content $Csv }
    ($stats.Values -join ',') | Add-Content $Csv
}
$text
