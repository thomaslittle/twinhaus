param([string]$Exe = (Join-Path $PSScriptRoot '../target-dev/release/twinhaus.exe'))
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
. (Join-Path $PSScriptRoot 'hidden-process.ps1')
$fixtureDir=Join-Path $env:TEMP ('twinhaus-manual-fixture-'+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $fixtureDir | Out-Null
$mockInfo = [Diagnostics.ProcessStartInfo]::new()
$mockInfo.FileName = 'python'
$mockInfo.WorkingDirectory = $repo
$mockInfo.UseShellExecute = $false
$mockInfo.CreateNoWindow = $true
$mockInfo.ArgumentList.Add((Join-Path $PSScriptRoot 'mock_homeassistant.py'))
$mockInfo.ArgumentList.Add($fixtureDir)
$mock = [Diagnostics.Process]::Start($mockInfo)
try {
  $portFile = Join-Path $fixtureDir 'port.txt'
  for ($i=0; $i -lt 100 -and !(Test-Path $portFile); $i++) {
    if ($mock.HasExited) { throw 'Local fixture server exited' }
    Start-Sleep -Milliseconds 100
  }
  if (!(Test-Path $portFile)) { throw 'Local fixture server did not start' }
  $port = [int](Get-Content $portFile -Raw)
  $root=(Join-Path $repo 'target/models')
$kws=Join-Path $root 'sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20'
$asr=Join-Path $root 'sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8'
$config=@{bridge_ip=$null;username=$null;ha_url="http://127.0.0.1:$port";onboarded=$true;mirror_screens=$false;tv_on=$false;monitors_on=$false;hub_on=$false;voice=@{room='Office';wake_phrase='Okay Twinhaus';room_entities=@{'light.office'='Office'};kws_encoder=(Join-Path $kws 'encoder-epoch-13-avg-2-chunk-16-left-64.int8.onnx');kws_decoder=(Join-Path $kws 'decoder-epoch-13-avg-2-chunk-16-left-64.onnx');kws_joiner=(Join-Path $kws 'joiner-epoch-13-avg-2-chunk-16-left-64.int8.onnx');kws_tokens=(Join-Path $kws 'tokens.txt');keywords=(Join-Path $PSScriptRoot 'okay_twinhaus_phonemes.txt');vad_model=(Join-Path $root 'silero_vad.onnx');asr_encoder=(Join-Path $asr 'encoder.int8.onnx');asr_decoder=(Join-Path $asr 'decoder.int8.onnx');asr_joiner=(Join-Path $asr 'joiner.int8.onnx');asr_tokens=(Join-Path $asr 'tokens.txt')}}
$config | ConvertTo-Json -Depth 8 | Set-Content (Join-Path $fixtureDir 'config.json') -Encoding utf8
$house=@{version=2;name='Fixture home';active=0;rooms=@(@{version=1;name='Office';room=@{w=14;d=12;h=8};items=@(@{id='office_light';kind='lamp.table';label='Office lights';pos=@(7,0,4);device='ha:light.office';hue='ha:light.office'})})}
$house | ConvertTo-Json -Depth 8 | Set-Content (Join-Path $fixtureDir 'house.json') -Encoding utf8
  $runtime = Join-Path $root 'sherpa-onnx-v2.0.1-cuda-13.x-cudnn-9.x-onnxruntime1.28.2-win-x64-cuda/lib'
  $runtimeDir = Join-Path $fixtureDir 'runtime'
  New-Item -ItemType Directory $runtimeDir | Out-Null
  $localExe = Join-Path $runtimeDir 'twinhaus.exe'
  Copy-Item -LiteralPath (Resolve-Path $Exe).Path -Destination $localExe
  foreach ($dll in @('onnxruntime.dll','onnxruntime_providers_shared.dll','onnxruntime_providers_cuda.dll','sherpa-onnx-c-api.dll','sherpa-onnx-cxx-api.dll')) {
    Copy-Item -LiteralPath (Join-Path $runtime $dll) -Destination $runtimeDir
  }
  $childEnv = @{
    TWINHAUS_MANUAL_FIXTURE = '1'
    TWINHAUS_DATA = $fixtureDir
    TWINHAUS_SELFTEST = $null
    TWINHAUS_SHOW = $null
    TWINHAUS_ALLOW_ADB = $null
    TWINHAUS_ALLOW_CAPTURE = $null
    PATH = "$runtimeDir;$env:PATH"
  }
  $launch = Start-TwinhausHidden -Exe $localExe -WorkingDirectory $repo -ErrorLog (Join-Path $fixtureDir 'app.err') -OutputLog (Join-Path $fixtureDir 'app.out') -ShareLogs -Environment $childEnv
  Write-Host "Fixture window started. Temporary data: $fixtureDir"
  Complete-TwinhausHidden $launch
  if ($launch.Process.ExitCode -ne 0) { throw "Fixture app exited: $($launch.Process.ExitCode)" }
} finally {
  if (!$mock.HasExited) { $mock.Kill(); $mock.WaitForExit() }
}
