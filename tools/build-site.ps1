<#
.SYNOPSIS
  Gathers site/index.html and the media and fonts it uses into dist/site, ready for any static host.
#>
param([string]$Out = (Join-Path $PSScriptRoot "..\dist\site"))
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
$media = Join-Path $Out "media"
New-Item -ItemType Directory -Force $media | Out-Null
Copy-Item (Join-Path $repo "site\index.html") $Out
Copy-Item (Join-Path $repo "docs\media\*") $media
Copy-Item (Join-Path $repo "assets\brand\twinhaus-icon.svg"), (Join-Path $repo "assets\brand\twinhaus-lockup-dark.svg"), (Join-Path $repo "assets\brand\apple-touch-icon.png") $media
Copy-Item (Join-Path $repo "assets\brand\twinhaus.ico") (Join-Path $Out "favicon.ico")
Copy-Item (Join-Path $repo "assets\fonts\IBMPlexSans-Medium.ttf"), (Join-Path $repo "assets\fonts\Geist-Regular.ttf"), (Join-Path $repo "assets\fonts\Geist-Medium.ttf"), (Join-Path $repo "assets\fonts\OFL-*.txt") $media
"Site ready in $Out"
