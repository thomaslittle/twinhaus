<#
.SYNOPSIS
  Renders the fixed hero views off-screen at 1920x1080.

.DESCRIPTION
  Starts isolated Twinhaus instances (throwaway TWINHAUS_DATA), stages the demo
  homes and writes one PNG per hero view plus frame-times.json. The views live
  in src/hero.rs. No input is sent to the desktop, and capture and adb stay off.

.EXAMPLE
  ./tools/hero.ps1 -Out target/hero-before
#>
param(
  [Parameter(Mandatory)][string]$Out,
  [string]$Exe = (Join-Path $PSScriptRoot "..\target\release\twinhaus.exe"),
  [int]$Timeout = 180
)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not (Test-Path $Exe)) { throw "No build at $Exe. Run 'cargo build --release' first." }
$Out = [IO.Path]::GetFullPath($Out, (Get-Location).Path)
New-Item -ItemType Directory -Force $Out | Out-Null
. (Join-Path $PSScriptRoot "hidden-process.ps1")

$gable = 'ops=[{"new_room":{"name":"Gable","size":[16,12,8],"walls":"plaster","floor":"oak","roof":"gable","peak":11}},{"add":{"kind":"window","id":"window","wall":"left","at":[6,4.6]}},{"add":{"kind":"window","id":"w2","wall":"back","at":[8,4.6],"size":[5,4.5,0.3]}}]|hero=gable'
foreach ($run in @(@{ set = "sample"; show = "hero=sample" }, @{ set = "living"; show = "preset=living|hero=living" }, @{ set = "gable"; show = $gable })) {
  $data = Join-Path ([IO.Path]::GetTempPath()) ("twinhaus-hero-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
  New-Item -ItemType Directory -Force $data | Out-Null
  '{"onboarded": true, "bridge_ip": "127.0.0.1:1", "username": "test"}' | Set-Content -Encoding utf8 (Join-Path $data "config.json")
  $env:TWINHAUS_DATA = $data
  $env:TWINHAUS_SHOW = $run.show
  $env:TWINHAUS_HERO_DIR = $Out
  try {
    $launch = Start-TwinhausHidden -Exe $Exe -WorkingDirectory $repo -ErrorLog (Join-Path $data "app.log") -OutputLog (Join-Path $data "out.txt")
  } finally {
    Remove-Item Env:TWINHAUS_DATA, Env:TWINHAUS_SHOW, Env:TWINHAUS_HERO_DIR -ErrorAction SilentlyContinue
  }
  $done = $launch.Process.WaitForExit($Timeout * 1000)
  if (-not $done) { Stop-Process -Id $launch.Process.Id -Force -ErrorAction SilentlyContinue }
  Complete-TwinhausHidden $launch
  if (-not $done) { Get-Content (Join-Path $data "app.log") -Tail 20; throw "Hero run '$($run.set)' timed out." }
  Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
}

$times = [ordered]@{}
foreach ($set in "sample", "living", "gable") {
  $file = Join-Path $Out "frame-times-$set.json"
  (Get-Content $file -Raw | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $times[$_.Name] = $_.Value }
  Remove-Item $file
}
$times | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $Out "frame-times.json")
$times.GetEnumerator() | ForEach-Object { "{0,-10} {1:N2} ms" -f $_.Key, $_.Value.gpu_ms }
