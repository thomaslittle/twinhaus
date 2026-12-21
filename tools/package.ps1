<#
.SYNOPSIS
  Packages a release build into a portable zip: the exe, the sample home and the licences.

.EXAMPLE
  cargo build --release; ./tools/package.ps1 -Version 0.1.0
#>
param(
  [string]$Version = "dev",
  [string]$Exe = (Join-Path $PSScriptRoot "..\target\release\twinhaus.exe"),
  [string]$OutDir = (Join-Path $PSScriptRoot "..\dist")
)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not (Test-Path $Exe)) { throw "No build at $Exe. Run 'cargo build --release' first." }

$name = "twinhaus-$Version-windows-x64"
$stage = Join-Path $OutDir $name
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force (Join-Path $stage "assets\fonts") | Out-Null

Copy-Item $Exe $stage
# The exe links to the speech runtime, so it does not start without these.
# The sherpa-onnx build script puts them next to the exe.
foreach ($dll in "sherpa-onnx-c-api.dll", "onnxruntime.dll", "onnxruntime_providers_shared.dll") {
  $from = Join-Path (Split-Path -Parent $Exe) $dll
  if (-not (Test-Path $from)) { throw "Missing $dll next to $Exe. Twinhaus would not start on another PC." }
  Copy-Item $from $stage
}
# Microsoft's C++ runtime. Many PCs have it, a freshly installed one does not.
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -property installationPath
$crt = Get-ChildItem (Join-Path $vs "VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT") -Directory | Sort-Object FullName | Select-Object -Last 1
if (-not $crt) { throw "No Visual C++ redistributable files found. Install the C++ build tools." }
foreach ($dll in "msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll") { Copy-Item (Join-Path $crt.FullName $dll) $stage }
# The app looks for assets\ next to the exe.
Copy-Item (Join-Path $repo "assets\sample_home.glb"), (Join-Path $repo "assets\scene.json") (Join-Path $stage "assets")
Copy-Item (Join-Path $repo "assets\fonts\OFL-*.txt") (Join-Path $stage "assets\fonts")
# The light probe; without it, reflections lose the room's shape.
New-Item -ItemType Directory -Force (Join-Path $stage "assets\env") | Out-Null
Copy-Item (Join-Path $repo "assets\env\room_daylight.hdr") (Join-Path $stage "assets\env")
Copy-Item (Join-Path $repo "LICENSE-MIT"), (Join-Path $repo "LICENSE-APACHE"), (Join-Path $repo "CHANGELOG.md") $stage

@'
Twinhaus: your place, in miniature.

Open twinhaus.exe and press "Look around". That's it.

If Windows says it protected your PC, that's because the app isn't code
signed yet. Choose "More info", then "Run anyway". If you'd rather not,
the source is on GitHub and you can build it yourself.

Keep the files in this folder together. The app needs them.

You need Windows 10 or 11 and a DirectX 12 graphics card.
Your home is saved on this PC, in %APPDATA%\Twinhaus.

Help and source: https://github.com/thomaslittle/twinhaus
'@ | Set-Content -Encoding utf8 (Join-Path $stage "Read me first.txt")

python (Join-Path $repo "tools\third-party-notices.py") (Join-Path $stage "THIRD-PARTY-NOTICES.txt")
if ($LASTEXITCODE -ne 0) { throw "Could not collect third-party licences." }

$zip = Join-Path $OutDir "$name.zip"
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path $stage -DestinationPath $zip
Remove-Item -Recurse -Force $stage
"Packaged $zip"
