param(
  [Parameter(Mandatory=$true)][string]$BinDir
)
$ErrorActionPreference='Stop'
$statusUrl='http://127.0.0.1:48787/api/status'
# Never contact a pre-existing service. A collision is a failing test, not a skip.
$probe=[System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback,48787)
try{$probe.Server.ExclusiveAddressUse=$true;$probe.Start()}finally{$probe.Stop()}
function Read-TestCore {
  $status=Invoke-RestMethod $statusUrl -TimeoutSec 2
  $process=Get-Process -Id ([int]$status.pid) -ErrorAction SilentlyContinue
  $a=Join-Path $root 'mics-core-a.exe'
  $b=Join-Path $root 'mics-core-b.exe'
  if(!$process -or ($process.Path -ine $a -and $process.Path -ine $b)){throw 'Status PID is not a Core from the test installation'}
  $status
}
$root=Join-Path $env:TEMP ("mics-launcher-test-"+$PID)
New-Item -ItemType Directory -Path $root -Force | Out-Null
$launcher=$null
try {
  Copy-Item (Join-Path $BinDir 'mics-only.exe') $root
  Copy-Item (Join-Path $BinDir 'mics-core.exe') (Join-Path $root 'mics-core-a.exe')
  Copy-Item (Join-Path $BinDir 'mics-core.exe') (Join-Path $root 'mics-core-b.exe')
  $launcher=Start-Process (Join-Path $root 'mics-only.exe') -WorkingDirectory $root -PassThru
  # No INI: core must exit but supervisor must survive and retain its state.
  Start-Sleep -Seconds 8
  $launcher.Refresh()
  if($launcher.HasExited){throw 'Launcher exited after a broken Core start'}
  $state=Get-Content (Join-Path $root 'data/core-state.json') -Raw | ConvertFrom-Json
  if($state.active.name -ne 'a'){throw 'Initial slot A not recorded'}
  if($state.previous.name -ne 'b' -or $state.previous.version -ne $state.active.version){throw 'Identical initial slot B not recorded'}
  # Fix local config without any Firebird or network access; launcher should restart core.
  @'
[mics]
enabled=0
agent_id=ci-test
display_name=CI
host=
port=3050
database=
user=
coordinator_url=
interval_seconds=30
'@ | Set-Content (Join-Path $root 'mics.ini') -Encoding ascii
  $core=$null
  for($i=0;$i -lt 35;$i++){
    try{$core=Read-TestCore}catch{}
    if($core -and $core.ok -and $core.mode -eq 'MIRROR_ONLY'){break}
    Start-Sleep -Seconds 2
  }
  if(!$core -or !$core.ok -or $core.mode -ne 'MIRROR_ONLY' -or $core.version -ne $state.active.version){throw 'Core failed to recover without launcher restart'}
  if(!$core.drain_supported){throw 'Cooperative drain capability not advertised'}
  $oldCoreId=[int]$core.pid
  # Regression: old periodic/repair markers cannot initiate a GitHub download.
  $request=Join-Path $root 'data/core-update.request'
  Set-Content -LiteralPath $request -Value 'auto' -Encoding ascii
  for($i=0;$i -lt 20 -and (Test-Path -LiteralPath $request);$i++){Start-Sleep -Milliseconds 250}
  if(Test-Path -LiteralPath $request){throw 'Invalid update marker was not consumed'}
  $h=Read-TestCore
  if($h.pid -ne $oldCoreId){throw 'Invalid update request interrupted live Core'}
  if((Get-Content (Join-Path $root 'data/launcher.log') -Raw) -match 'CORE_STAGED|CORE_DOWNLOAD_FAILED|CORE_NO_UPDATE'){throw 'Invalid marker initiated download'}

  # Real candidate EXE starts under the same non-shell Windows token.
  # It must acknowledge its exact PID before it can obtain the core lock.
  $token="$PID-123456789"
  $gateReady=Join-Path $root "data/core-gate-$token.ready"
  $gateGo=Join-Path $root "data/core-gate-$token.go"
  $parked=$null
  try{
    $info=New-Object Diagnostics.ProcessStartInfo
    $info.FileName=Join-Path $root 'mics-core-b.exe'
    $info.WorkingDirectory=$root
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.EnvironmentVariables['MICS_SUPERVISED']='1'
    $info.EnvironmentVariables['MICS_LAUNCHER_VERSION']='1.0.9'
    $info.EnvironmentVariables['MICS_CORE_START_GATE']=$token
    $parked=[Diagnostics.Process]::Start($info)
    for($i=0;$i -lt 100 -and !(Test-Path $gateReady);$i++){
      if($parked.HasExited){throw 'Candidate exited before acknowledging start gate'}
      Start-Sleep -Milliseconds 100
    }
    if(!(Test-Path $gateReady) -or (Get-Content $gateReady -Raw) -cne "$($parked.Id):$($state.active.version)"){throw 'Candidate startup gate PID/version mismatch'}
    # A wrong permit must not release the candidate or disrupt the live Core.
    [IO.File]::WriteAllText($gateGo,'0')
    Start-Sleep -Seconds 2
    $h=Read-TestCore
    if($parked.HasExited -or $h.pid -ne $oldCoreId -or $h.mode -ne 'MIRROR_ONLY'){throw 'Parked candidate disrupted the active Core'}
    # Simulate a denied/aborted candidate: the live Core must stay online.
    $parked.Kill()
    if(!$parked.WaitForExit(5000)){throw 'Candidate did not terminate'}
    $h=Read-TestCore
    if($h.pid -ne $oldCoreId){throw 'Candidate failure changed the active Core'}
  }finally{
    if($parked -and !$parked.HasExited){$parked.Kill();$parked.WaitForExit()}
    Remove-Item $gateReady,$gateGo -Force -ErrorAction SilentlyContinue
  }
  # Wrong PID must not stop the healthy Core.
  Set-Content (Join-Path $root 'data/core-drain.request') -Value '0' -Encoding ascii
  Start-Sleep -Seconds 6
  if(!(Get-Process -Id $oldCoreId -ErrorAction SilentlyContinue)){throw 'Wrong PID drained the Core'}
  Set-Content (Join-Path $root 'data/core-drain.request') -Value "$oldCoreId" -Encoding ascii
  $restarted=$null
  for($i=0;$i -lt 40;$i++){
    try{$candidate=Read-TestCore}catch{$candidate=$null}
    if($candidate -and $candidate.pid -ne $oldCoreId -and $candidate.mode -eq 'MIRROR_ONLY'){$restarted=$candidate;break}
    Start-Sleep -Seconds 2
  }
  Remove-Item (Join-Path $root 'data/core-drain.request') -Force -ErrorAction SilentlyContinue
  if(!$restarted -or (Get-Process -Id $oldCoreId -ErrorAction SilentlyContinue)){throw 'Cooperative drain did not exit before replacement'}
  $coreId=[int]$restarted.pid
  $status=Get-Content (Join-Path $root 'data/launcher-status.json') -Raw | ConvertFrom-Json
  if($status.launcher_pid -ne $launcher.Id -or $status.launcher_version -ne '1.0.9'){throw 'Launcher identity/version status missing'}
  $shutdown=Join-Path $root 'data/launcher-drain.request'
  Set-Content $shutdown -Value '0' -Encoding ascii
  Start-Sleep -Seconds 4
  if($launcher.HasExited){throw 'Wrong Launcher PID drained supervisor'}
  Set-Content $shutdown -Value $launcher.Id -Encoding ascii
  if(!$launcher.WaitForExit(125000)){throw 'Launcher did not drain cooperatively'}
  if($launcher.ExitCode -ne 0){throw 'Launcher drain failed'}
  for($i=0;$i -lt 10;$i++){
    if(!(Get-Process -Id $coreId -ErrorAction SilentlyContinue)){break}
    Start-Sleep -Seconds 1
  }
  if(Get-Process -Id $coreId -ErrorAction SilentlyContinue){throw 'Core survived launcher termination'}
  # Preserve the original forced-crash job lifetime regression as well.
  $launcher=Start-Process (Join-Path $root 'mics-only.exe') -WorkingDirectory $root -PassThru
  $core=$null
  for($i=0;$i -lt 35;$i++){
    try{$h=Read-TestCore}catch{$h=$null}
    if($h -and $h.ok -and $h.mode -eq 'MIRROR_ONLY' -and $h.pid -ne $coreId){$core=$h;break}
    Start-Sleep -Seconds 2
  }
  if(!$core){throw 'Core did not recover after supervisor restart'}
  $coreId=[int]$core.pid
  Stop-Process -Id $launcher.Id -Force
  $launcher.WaitForExit()
  for($i=0;$i -lt 10;$i++){
    if(!(Get-Process -Id $coreId -ErrorAction SilentlyContinue)){break}
    Start-Sleep -Seconds 1
  }
  if(Get-Process -Id $coreId -ErrorAction SilentlyContinue){throw 'Core survived forced launcher termination'}
  Write-Host 'Launcher recovery, PID-scoped cooperative shutdown and child lifetime verified'
}catch{
  $log=Join-Path $root 'data/launcher.log'
  if(Test-Path -LiteralPath $log){
    # Only enumerate known lifecycle markers; do not print arbitrary log content.
    Get-Content -LiteralPath $log -Tail 30 | ForEach-Object {
      if($_ -match '\b(CORE_EXIT|CORE_START|CORE_LAUNCH_FAILED|CORE_RESTART|CORE_DRAIN_TIMEOUT_KEEP_CURRENT)\b'){Write-Host "Launcher marker: $($Matches[1])"}
    }
  }
  throw
}finally{
  if($launcher -and !$launcher.HasExited){Stop-Process -Id $launcher.Id -Force -ErrorAction SilentlyContinue}
  Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
}
