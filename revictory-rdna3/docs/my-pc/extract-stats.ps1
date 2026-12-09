# Pulls the per-second performance lines out of a ReVIctory log (play-*.log or
# launcher-output.txt), strips colour codes, replaces the Windows user folder,
# and writes a small text file plus a per-second summary table.
#
#   .\docs\my-pc\extract-stats.ps1 -Log "$env:LOCALAPPDATA\revictory\logs\launcher-output.txt" -Out run.txt
#
# The summary columns: card busy % (the card's clock line), the submitting
# thread's work and its waits for the card, for the title and for list
# translation (ms per frame), and the cost of one translated list call (us).
param(
    [Parameter(Mandatory)] [string] $Log,
    [Parameter(Mandatory)] [string] $Out
)

$esc = [char]27
$lines = Get-Content -LiteralPath $Log | ForEach-Object { $_ -replace "$esc\[[0-9;]*m", '' }
$home_ = [regex]::Escape($env:USERPROFILE)
$lines = $lines | ForEach-Object { $_ -replace $home_, '%USERPROFILE%' }

$keep = @(
    'host D3D12 adapter', 'pipeline workers', 'caches sized', 'placed by priority alone.*victory-submit',
    'FidelityFX: selected', 'frame generation loaded', 'quality: the title', 'the live quality levels',
    'commit valve', ' fps, ', "the card's clock per frame", 'that thread worked', "the line's thread stood",
    'list calls translated by threads', 'of the waiting for the card in settles'
)
$pattern = ($keep -join '|')
$picked = $lines | Where-Object { $_ -match $pattern } |
    ForEach-Object { if ($_.Length -gt 700) { $_.Substring(0, 700) + ' ...' } else { $_ } }

# Per-second summary: one row for each second with all five readings.
$card = @{}; $work = @{}; $stood = @{}
foreach ($l in $lines) {
    if ($l -match "T(\S{8}).*?the card's clock per frame: nothing of ours queued [\d.]+ ms \(the card about (\d+)% busy.*?stood waiting for the card ([\d.]+) ms") { $card[$matches[1]] = @($matches[2], $matches[3]) }
    elseif ($l -match 'T(\S{8}).*?that thread worked ([\d.]+) ms') { $work[$matches[1]] = $matches[2] }
    elseif ($l -match "T(\S{8}).*?the line's thread stood.*?: ([\d.]+) ms with nothing in the line.*?, ([\d.]+) ms at lists not yet") { $stood[$matches[1]] = @($matches[2], $matches[3]) }
}
$rows = foreach ($l in $lines) {
    if ($l -match 'T(\S{8}).*?list calls translated by threads of ours per frame \(VICTORY_THIN\): (\d+) in ([\d.]+) ms') {
        $t = $matches[1]; $calls = [double]$matches[2]
        if ($calls -gt 5000 -and $card[$t] -and $work[$t] -and $stood[$t]) {
            '{0}  busy={1,3}%  submit_worked={2,5} ms  waited_card={3,5} ms  title_idle={4,5} ms  waited_translation={5,5} ms  us_per_call={6,5}' -f `
                $t, $card[$t][0], $work[$t], $card[$t][1], $stood[$t][0], $stood[$t][1], [math]::Round([double]$matches[3] * 1000 / $calls, 2)
        }
    }
}

$text = @("# Extracted from $(Split-Path $Log -Leaf) by extract-stats.ps1", '', '## Per second, in the world', '') + $rows + @('', '## The lines it was made from', '') + $picked
Set-Content -LiteralPath $Out -Value $text -Encoding utf8
"{0}: {1} summary rows, {2} lines, {3:N0} KB" -f $Out, @($rows).Count, @($picked).Count, ((Get-Item $Out).Length / 1KB)
