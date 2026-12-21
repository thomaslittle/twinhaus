<#
.SYNOPSIS
  Runs the in-app end-to-end suite against a throwaway data directory.

.DESCRIPTION
  Starts a release build of Twinhaus with TWINHAUS_SELFTEST=1, waits for it to
  quit, and prints failures plus the e2e.json summary. Your real house, config
  and any running Twinhaus are never touched. The suite never injects OS input,
  captures screens, talks to a TV or sends a prompt to an AI.

.EXAMPLE
  cargo build --release; ./tools/e2e.ps1
.EXAMPLE
  ./tools/e2e.ps1 -Onboarding   # start from a clean install instead of a returning user
#>
param(
  [string]$Exe = (Join-Path $PSScriptRoot "..\target\release\twinhaus.exe"),
  [int]$Timeout = 240,
  [switch]$Onboarding,
  [string]$Report
)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not (Test-Path $Exe)) { throw "No build at $Exe. Run 'cargo build --release' first." }

$data = Join-Path ([IO.Path]::GetTempPath()) ("twinhaus-e2e-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force $data | Out-Null
if (-not $Onboarding) {
  # A returning user with an unreachable bridge, so nothing on the LAN is contacted.
  '{"onboarded": true, "bridge_ip": "127.0.0.1:1", "username": "none"}' | Set-Content -Encoding utf8 (Join-Path $data "config.json")
}

$env:TWINHAUS_DATA = $data
$env:TWINHAUS_SELFTEST = "1"
$env:TWINHAUS_E2E_QUIT = "1"
$log = Join-Path $data "app.log"
try {
  . (Join-Path $PSScriptRoot "hidden-process.ps1")
  $launch = Start-TwinhausHidden -Exe $Exe -WorkingDirectory $repo -ErrorLog $log -OutputLog (Join-Path $data "out.txt")
  $p = $launch.Process
} finally {
  Remove-Item Env:TWINHAUS_DATA, Env:TWINHAUS_SELFTEST, Env:TWINHAUS_E2E_QUIT -ErrorAction SilentlyContinue
}

if (-not $p.WaitForExit($Timeout * 1000)) {
  Write-Warning "Timed out after $Timeout s"
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
Complete-TwinhausHidden $launch
Get-Content $log | Select-String -Pattern "E2E FAIL|E2E DONE|panicked| ERROR " | ForEach-Object { $_.Line }
$summary = Join-Path $data "e2e.json"
$code = 1
if (Test-Path $summary) {
  $json = Get-Content $summary -Raw
  $json
  if ($Report) { Copy-Item $summary $Report -Force }
  if (($json | ConvertFrom-Json).fail -eq 0) { $code = 0 }
} else {
  Write-Warning "No e2e.json"
  Get-Content $log -Tail 30
}
Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
exit $code
