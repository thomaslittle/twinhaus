<#
.SYNOPSIS
  Renders the demo home's stills and film clips off-screen at 1920x1080.

.DESCRIPTION
  Starts isolated Twinhaus instances (throwaway TWINHAUS_DATA) on the invented
  demo home and writes one PNG per view, or numbered JPEG frames per clip with
  -Film. The cameras live in src/hero.rs. No input is sent to the desktop, and
  screen capture and adb stay off, so nothing from this PC can appear.

.EXAMPLE
  ./tools/demo-media.ps1 -Out D:\scratch\stills
.EXAMPLE
  ./tools/demo-media.ps1 -Film -Out D:\scratch\film -Set studio
#>
param(
  [Parameter(Mandatory)][string]$Out,
  [string]$Exe = (Join-Path $PSScriptRoot "..\target\release\twinhaus.exe"),
  [ValidateSet("house", "studio")][string[]]$Set = @("house", "studio"),
  [switch]$Film,
  [int]$Timeout = 300
)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not (Test-Path $Exe)) { throw "No build at $Exe. Run 'cargo build --release' first." }
$Out = [IO.Path]::GetFullPath($Out, (Get-Location).Path)
New-Item -ItemType Directory -Force $Out | Out-Null
. (Join-Path $PSScriptRoot "hidden-process.ps1")

$step = if ($Film) { "film" } else { "hero" }
# "demo" opens the whole house; "openroom" then goes into one room.
$open = @{ house = "demo|$step=demo"; studio = "demo|openroom=Garden_studio|$step=demo-studio" }
foreach ($name in $Set) {
  $data = Join-Path ([IO.Path]::GetTempPath()) ("twinhaus-demo-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
  New-Item -ItemType Directory -Force $data | Out-Null
  '{"onboarded": true, "bridge_ip": "127.0.0.1:1", "username": "test", "matched_monitors": true}' | Set-Content -Encoding utf8 (Join-Path $data "config.json")
  $env:TWINHAUS_DATA = $data
  $env:TWINHAUS_SHOW = $open[$name]
  $env:TWINHAUS_HERO_DIR = $Out
  try {
    $launch = Start-TwinhausHidden -Exe $Exe -WorkingDirectory $repo -ErrorLog (Join-Path $data "app.log") -OutputLog (Join-Path $data "out.txt")
  } finally {
    Remove-Item Env:TWINHAUS_DATA, Env:TWINHAUS_SHOW, Env:TWINHAUS_HERO_DIR -ErrorAction SilentlyContinue
  }
  $done = $launch.Process.WaitForExit($Timeout * 1000)
  if (-not $done) { Stop-Process -Id $launch.Process.Id -Force -ErrorAction SilentlyContinue }
  Complete-TwinhausHidden $launch
  Get-Content (Join-Path $data "app.log") | Select-String "HERO|FILM| ERROR |panicked" | ForEach-Object { $_.Line }
  Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
  if (-not $done) { throw "Demo run '$name' timed out." }
}
Remove-Item (Join-Path $Out "frame-times-demo*.json") -ErrorAction SilentlyContinue
