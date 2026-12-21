# Start a test binary without allocating a Windows console. GUI windows remain visible.
function Start-TwinhausHidden {
  param([string]$Exe, [string]$WorkingDirectory, [string]$ErrorLog, [string]$OutputLog, [switch]$ShareLogs, [hashtable]$Environment = @{})
  $info = [Diagnostics.ProcessStartInfo]::new()
  $info.FileName = $Exe
  $info.WorkingDirectory = $WorkingDirectory
  $info.UseShellExecute = $false
  $info.CreateNoWindow = $true
  $info.RedirectStandardError = $true
  $info.RedirectStandardOutput = $true
  foreach ($name in $Environment.Keys) {
    if ($null -eq $Environment[$name]) { $null = $info.Environment.Remove($name) }
    else { $info.Environment[$name] = [string]$Environment[$name] }
  }
  $process = [Diagnostics.Process]::Start($info)
  if ($ShareLogs) {
    $errorFile = [IO.File]::Open($ErrorLog, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::Read)
    $outputFile = [IO.File]::Open($OutputLog, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::Read)
  } else {
    $errorFile = [IO.File]::Create($ErrorLog)
    $outputFile = [IO.File]::Create($OutputLog)
  }
  [pscustomobject]@{
    Process = $process
    ErrorFile = $errorFile
    OutputFile = $outputFile
    ErrorCopy = $process.StandardError.BaseStream.CopyToAsync($errorFile)
    OutputCopy = $process.StandardOutput.BaseStream.CopyToAsync($outputFile)
  }
}
function Complete-TwinhausHidden {
  param($Launch)
  $Launch.Process.WaitForExit()
  $null = $Launch.ErrorCopy.GetAwaiter().GetResult()
  $null = $Launch.OutputCopy.GetAwaiter().GetResult()
  $Launch.ErrorFile.Dispose()
  $Launch.OutputFile.Dispose()
}
