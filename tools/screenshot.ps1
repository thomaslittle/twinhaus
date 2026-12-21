<#
.SYNOPSIS
  Captures a staged Twinhaus state to a PNG, for docs and visual review.

.DESCRIPTION
  Starts an isolated Twinhaus (throwaway TWINHAUS_DATA), stages a state with
  TWINHAUS_SHOW, resizes the window without activating it, and captures only
  that window with PrintWindow. No input is sent to the desktop, and screen
  mirroring and adb stay off.

.EXAMPLE
  ./tools/screenshot.ps1 -Show "faketurn" -Wait 14 -Out docs/images/studio.png
.EXAMPLE
  ./tools/screenshot.ps1 -Show "house|preset=bedroom" -Out house.png
.EXAMPLE
  python tools/mock_bridge.py   # in another terminal, then:
  ./tools/screenshot.ps1 -Bridge 127.0.0.1:8080 -Show "select=bed" -Out bed.png
#>
param(
  [string]$Show = "",
  [string]$Out = "twinhaus.png",
  [string]$LogOut = "",
  [int]$Wait = 6,
  [switch]$Onboarding,
  [string]$Exe = (Join-Path $PSScriptRoot "..\target\release\twinhaus.exe"),
  [int]$Width = 1600, [int]$Height = 1000,
  [double]$ResizeDelay = 0,
  # Point at tools/mock_bridge.py (127.0.0.1:8080) to show linked lights.
  [string]$Bridge = "127.0.0.1:1"
)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not (Test-Path $Exe)) { throw "No build at $Exe. Run 'cargo build --release' first." }
$Out = [IO.Path]::GetFullPath($Out, (Get-Location).Path)

$data = Join-Path ([IO.Path]::GetTempPath()) ("twinhaus-shot-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force $data | Out-Null
if (-not $Onboarding) {
  "{""onboarded"": true, ""bridge_ip"": ""$Bridge"", ""username"": ""test""}" | Set-Content -Encoding utf8 (Join-Path $data "config.json")
}
$env:TWINHAUS_DATA = $data
$env:TWINHAUS_SHOW = $Show
try {
  . (Join-Path $PSScriptRoot "hidden-process.ps1")
  $launch = Start-TwinhausHidden -Exe $Exe -WorkingDirectory $repo -ErrorLog (Join-Path $data "app.log") -OutputLog (Join-Path $data "out.txt")
  $p = $launch.Process
} finally {
  Remove-Item Env:TWINHAUS_DATA, Env:TWINHAUS_SHOW -ErrorAction SilentlyContinue
}

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class TwinhausShot {
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
}
"@
[TwinhausShot]::SetProcessDPIAware() | Out-Null
try {
  $hw = [IntPtr]::Zero
  for ($i = 0; $i -lt 80 -and $hw -eq [IntPtr]::Zero; $i++) {
    Start-Sleep -Milliseconds 250
    $p.Refresh()
    $hw = $p.MainWindowHandle
  }
  if ($hw -eq [IntPtr]::Zero) { throw "Twinhaus never opened a window. Log: $data\app.log" }
  if ($ResizeDelay -gt 0) { Start-Sleep -Milliseconds ([int]($ResizeDelay * 1000)) }
  # SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE: never steals focus.
  # Windows keeps an invisible resize frame around the window: ask for that much
  # more, then trim it, so the picture is exactly the size asked for.
  $r = New-Object TwinhausShot+RECT; $v = New-Object TwinhausShot+RECT
  [TwinhausShot]::GetWindowRect($hw, [ref]$r) | Out-Null
  [TwinhausShot]::DwmGetWindowAttribute($hw, 9, [ref]$v, 16) | Out-Null # DWMWA_EXTENDED_FRAME_BOUNDS
  $fl = $v.L - $r.L; $ft = $v.T - $r.T; $fr = $r.R - $v.R; $fb = $r.B - $v.B
  [TwinhausShot]::SetWindowPos($hw, [IntPtr]::Zero, 0, 0, $Width + $fl + $fr, $Height + $ft + $fb, 0x0010 -bor 0x0004 -bor 0x0002) | Out-Null
  Start-Sleep -Seconds $Wait
  [TwinhausShot]::GetWindowRect($hw, [ref]$r) | Out-Null
  $bmp = New-Object System.Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $dc = $g.GetHdc()
  [TwinhausShot]::PrintWindow($hw, $dc, 2) | Out-Null # PW_RENDERFULLCONTENT
  $g.ReleaseHdc($dc)
  $full = $bmp
  $bmp = $full.Clone([System.Drawing.Rectangle]::new($fl, $ft, $full.Width - $fl - $fr, $full.Height - $ft - $fb), $full.PixelFormat)
  $bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
  "Saved $($bmp.Width)x$($bmp.Height) to $Out"
} finally {
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
  Complete-TwinhausHidden $launch
  if ($LogOut -and (Test-Path -LiteralPath (Join-Path $data "app.log"))) {
    $captureLog = [IO.Path]::GetFullPath($LogOut, (Get-Location).Path)
    Copy-Item -LiteralPath (Join-Path $data "app.log") -Destination $captureLog -Force
  }
  Start-Sleep -Milliseconds 400
  Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
}
