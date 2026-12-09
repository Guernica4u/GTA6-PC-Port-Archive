# Copies the PortWatch Lab database backups from the VPS to this PC, so the Lab survives losing the server.
# The server snapshots the database at 03:30 and 15:30 UTC and keeps a week (portwatch-lab-backup.timer); this
# copies the ones the PC doesn't have yet, checks each one unpacks cleanly, and keeps 30 days here.
# Runs daily as the Windows task "PortWatch Lab backups" (and at logon, catching up after the PC was off).
# Copy of server/vps/pull-lab-backups.ps1 in the repo; the task runs the one in %USERPROFILE%\.portwatch\vps.
$ErrorActionPreference = 'Stop'
$ssh = 'C:\Program Files\Git\usr\bin\ssh.exe'
$scp = 'C:\Program Files\Git\usr\bin\scp.exe'
$cfg = "$env:USERPROFILE\.portwatch\vps\config"
$dir = "$env:USERPROFILE\.portwatch\lab-backups"
$log = Join-Path $dir 'pull.log'
$keepDays = 30

New-Item -ItemType Directory -Force $dir | Out-Null
function Write-Log($text) { Add-Content -Path $log -Value "$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') $text" }

# Reads the whole file through gzip, which checks its CRC: a cut-off download fails here.
function Test-Gzip($path) {
  $file = [IO.File]::OpenRead($path)
  try {
    $gz = New-Object IO.Compression.GZipStream($file, [IO.Compression.CompressionMode]::Decompress)
    $buf = New-Object byte[] 1048576
    $total = 0
    while (($n = $gz.Read($buf, 0, $buf.Length)) -gt 0) { $total += $n }
    $gz.Dispose()
    return $total
  } finally { $file.Dispose() }
}

Push-Location $dir   # scp takes "C:\..." for a host called C, so copy to a plain file name here
try {
  $names = & $ssh -F $cfg pw 'ls -1 /srv/lab/backups'
  if ($LASTEXITCODE -ne 0) { throw "could not list the server's backups (ssh exit $LASTEXITCODE)" }
  $new = @($names | Where-Object { $_ -match '^lab-\d{4}-\d{2}-\d{2}-\d{4}\.db\.gz$' -and -not (Test-Path $_) })
  foreach ($name in $new) {
    & $scp -q -p -F $cfg "pw:/srv/lab/backups/$name" "$name.part"
    if ($LASTEXITCODE -ne 0) { throw "copying $name failed (scp exit $LASTEXITCODE)" }
    $size = Test-Gzip (Join-Path $dir "$name.part")
    Move-Item -Force "$name.part" $name
    Write-Log "copied $name ($([math]::Round((Get-Item $name).Length / 1MB, 1)) MB, $([math]::Round($size / 1MB, 1)) MB database)"
  }
  $old = @(Get-ChildItem -Filter 'lab-*.db.gz' | Where-Object { $_.LastWriteTime -lt (Get-Date).AddDays(-$keepDays) })
  $old | Remove-Item
  $kept = @(Get-ChildItem -Filter 'lab-*.db.gz').Count
  Write-Log "done: $($new.Count) new, $($old.Count) older than $keepDays days removed, $kept kept"
} catch {
  Get-ChildItem -Filter '*.part' -ErrorAction SilentlyContinue | Remove-Item
  Write-Log "FAILED: $($_.Exception.Message)"
  exit 1
} finally {
  Pop-Location
}
