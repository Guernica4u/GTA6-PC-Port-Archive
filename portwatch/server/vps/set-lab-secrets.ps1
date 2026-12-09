# Saves the PortWatch Lab's secrets on the VPS (/etc/portwatch-lab.env) and restarts the Lab. Runs on the PC.
# Copy of server/vps/set-lab-secrets.ps1 in the repo; the PC keeps one in %USERPROFILE%\.portwatch\vps.
# What you paste is hidden on screen and goes straight to the server over SSH.
# Run:  & "$env:USERPROFILE\.portwatch\vps\set-lab-secrets.ps1"
$ssh = 'C:\Program Files\Git\usr\bin\ssh.exe'
$cfg = "$env:USERPROFILE\.portwatch\vps\config"

$settings = @(
  @('FLUXER_CLIENT_SECRET', 'needed for "Log in with Fluxer". Fluxer developer portal, your PortWatch Lab application, OAuth2, Client Secret (reset it if it is not shown; nothing else uses it).'),
  @('FLUXER_BOT_TOKEN', 'needed for roles and member checks. Railway, the Lab bot service, Variables, FLUXER_BOT_TOKEN (copy it from there, do not reset it or the bot stops).'),
  @('LAB_WEBHOOK_NOMINATIONS', 'optional: posts new nominations. Fluxer, #nominations channel, Integrations, Webhooks, copy URL.'),
  @('LAB_WEBHOOK_TESTING', 'optional: posts builds opened for testing. Fluxer, #testing channel, Integrations, Webhooks, copy URL.')
)

# The admin token (shared with the scoring job, the bot and the PC scripts) is copied from this PC's own store.
$store = "$env:USERPROFILE\.portwatch\lab-settings.xml"
if (Test-Path $store) {
  $h = Import-Clixml $store
  if ($h['LAB_ADMIN_TOKEN']) {
    $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($h['LAB_ADMIN_TOKEN'])
    $value = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr)
    [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr)
    "LAB_ADMIN_TOKEN`n$value`n" | & $ssh -F $cfg pw portwatch-lab-secret
    $value = $null
  }
}

Write-Host 'PortWatch Lab secrets for the Hetzner server. Paste each one (right-click or Ctrl+V), then Enter.'
Write-Host 'Just press Enter to skip one.'
foreach ($s in $settings) {
  $name = $s[0]
  Write-Host ''
  Write-Host $name -ForegroundColor Cyan
  Write-Host "  $($s[1])"
  $secure = Read-Host '  Paste' -AsSecureString
  $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
  $value = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr)
  [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr)
  $value = $value.Trim()
  if (-not $value) { Write-Host '  skipped'; continue }
  "$name`n$value`n" | & $ssh -F $cfg pw portwatch-lab-secret
  $value = $null
}

Write-Host ''
& $ssh -F $cfg pw 'systemctl restart portwatch-lab && sleep 1 && systemctl is-active portwatch-lab'
Write-Host 'Done. You can close this tab.'
