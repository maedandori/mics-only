param(
 [Parameter(Mandatory=$true)][string]$Root,
 [ValidateSet('all','launcher','settings','web','unblock')][string]$Component='all',
 [string]$RequestId='',
 [int]$SettingsPid=0,
 [string]$CurrentSettings='',
 [int]$BootstrapCorePid=0,
 [string]$BootstrapCoreVersion='',
 [string]$BootstrapTask=''
)
$ErrorActionPreference='Stop'
$Root=[IO.Path]::GetFullPath($Root)
$data=Join-Path $Root 'data'
[IO.Directory]::CreateDirectory($data)|Out-Null
$statusPath=Join-Path $data 'component-update-status.json'
$lock=$null;$stage=$null;$keepStage=$false;$settingsClosed=$false;$bootstrap=$BootstrapCorePid -gt 0;$legacyStopped=$false;$oldLauncher=$null;$drainFile=$null;$legacyBootstrap=$false
function Set-UpdateStatus([string]$phase,[string]$message){
 try{
  $v=@{id=$RequestId;component=$Component;status=$phase;message=$message;settings_pid=$SettingsPid}|ConvertTo-Json -Compress
  $tmp=$statusPath+'.tmp'
  [IO.File]::WriteAllText($tmp,$v,(New-Object Text.UTF8Encoding($false)))
  if(Test-Path -LiteralPath $statusPath){[IO.File]::Replace($tmp,$statusPath,($statusPath+'.old'));Remove-Item -LiteralPath ($statusPath+'.old') -Force -ErrorAction SilentlyContinue}else{[IO.File]::Move($tmp,$statusPath)}
 }catch{}
}
function Read-JsonFile([string]$path){try{Get-Content -LiteralPath $path -Raw -Encoding UTF8|ConvertFrom-Json}catch{$null}}
function Own-Processes([string]$name){
 $path=Join-Path $Root ($name+'.exe')
 @(Get-CimInstance Win32_Process -Filter ("name='"+$name+".exe'") -ErrorAction Stop|Where-Object{$_.ExecutablePath -ieq $path})
}
function LocalHealth {try{Invoke-RestMethod 'http://127.0.0.1:8787/api/status' -TimeoutSec 2}catch{$null}}
function Valid-Version([string]$v){$v -match '^(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$'}
function Installed-SettingsVersion([string]$path){
 if(!(Test-Path -LiteralPath $path -PathType Leaf)){return $null}
 $info=[Diagnostics.FileVersionInfo]::GetVersionInfo($path)
 foreach($raw in @($info.ProductVersion,$info.FileVersion)){
  # Only strip a fourth zero, not the patch number of a three-part version.
  $v=([string]$raw).Trim()
  if($v -match '^\d+\.\d+\.\d+\.0$'){$v=$v.Substring(0,$v.Length-2)}
  if(Valid-Version $v){return $v}
 }
 return $null
}
function Needs-VersionUpdate([string]$installed,[string]$target){
 if(!(Valid-Version $target)){throw 'Invalid target version'}
 return !(Valid-Version $installed) -or [version]$installed -lt [version]$target
}
function Wait-OwnExit([int]$procId,[int]$seconds){
 for($i=0;$i -lt $seconds;$i++){
  if(-not (Get-Process -Id $procId -ErrorAction SilentlyContinue)){return $true}
  Start-Sleep -Seconds 1
 }
 return (-not (Get-Process -Id $procId -ErrorAction SilentlyContinue))
}
function Test-Launcher([int]$procId,[string]$expected,[bool]$wasActive){
 for($i=0;$i -lt 180;$i++){
  if(-not (Get-Process -Id $procId -ErrorAction SilentlyContinue)){return $false}
  $s=Read-JsonFile (Join-Path $data 'launcher-status.json')
  $h=LocalHealth
  if($s.launcher_pid -eq $procId -and $s.launcher_version -eq $expected -and $s.phase -eq 'RUNNING' -and $h.ok -and $h.version -eq $s.core_version){
   $cores=@(Own-Processes 'mics-core-a')+@(Own-Processes 'mics-core-b')
   if($cores.Count -eq 1 -and $cores[0].ProcessId -eq $h.pid -and $cores[0].ParentProcessId -eq $procId){
    if($wasActive){if($h.mode -eq 'ACTIVE' -and $h.firebird_ok -eq $true -and $h.sync_status -eq 'SYNCED'){return $true}}
    elseif($h.mode -in @('ACTIVE','STANDBY','MIRROR_ONLY')){return $true}
   }
  }
  Start-Sleep -Seconds 1
 }
 return $false
}
function Download-VerifiedRelease($release,[string]$assetName,[string]$destination){
 $tag=[string]$release.tag_name
 if($release.draft -or $tag -notmatch '^(v|web-v|mw)\d+\.\d+\.\d+$'){throw 'Invalid release tag'}
 $assets=@($release.assets|Where-Object{$_.name -ceq $assetName})
 if($assets.Count -ne 1){throw 'Missing unique release asset'}
 $asset=$assets[0];$expectedUrl="https://github.com/maedandori/mics-only/releases/download/$tag/$assetName"
 if($asset.browser_download_url -cne $expectedUrl -or [long]$asset.size -le 0 -or [long]$asset.size -gt 120MB -or [string]$asset.digest -notmatch '^sha256:[a-fA-F0-9]{64}$'){throw 'Untrusted release metadata'}
 Invoke-WebRequest -UseBasicParsing -Uri $expectedUrl -OutFile $destination -TimeoutSec 180
 if((Get-Item -LiteralPath $destination).Length -ne [long]$asset.size -or (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ine ([string]$asset.digest).Substring(7)){throw 'Release SHA256/size mismatch'}
}
# Only remove the Internet origin mark after the exact file hash is verified.
function Get-SafeExe([string]$path){
 $item=Get-Item -LiteralPath $path -ErrorAction Stop
 if($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){throw 'Unsafe executable path'}
 return $item
}
function Has-InternetMark([string]$path){
 $null=Get-SafeExe $path
 return @((Get-Item -LiteralPath $path -Stream * -ErrorAction Stop)|Where-Object Stream -eq 'Zone.Identifier').Count -gt 0
}
function Unblock-VerifiedExe([string]$path,[string]$expectedHash){
 $null=Get-SafeExe $path
 if($expectedHash -notmatch '^[a-fA-F0-9]{64}$' -or (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ine $expectedHash){throw 'Executable SHA256 mismatch; Internet mark retained'}
 if(Has-InternetMark $path){
  Unblock-File -LiteralPath $path -ErrorAction Stop
  if(Has-InternetMark $path){throw 'Internet mark could not be removed'}
  return $true
 }
 return $false
}
function Read-VerifiedExeHashes([string]$zip){
 Add-Type -AssemblyName System.IO.Compression.FileSystem
 $archive=[IO.Compression.ZipFile]::OpenRead($zip)
 $hashes=@{}
 try{
  foreach($name in @('mics-only.exe','mics-only-settings.exe','mics-core-a.exe','mics-core-b.exe')){
   $entry=@($archive.Entries|Where-Object FullName -ceq $name)
   if($entry.Count -ne 1 -or $entry[0].Length -le 0 -or $entry[0].Length -gt 60MB){continue}
   $stream=$entry[0].Open();$sha=[Security.Cryptography.SHA256]::Create()
   try{$hashes[$name]=[BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','')}finally{$sha.Dispose();$stream.Dispose()}
  }
 }finally{$archive.Dispose()}
 return $hashes
}
function Unblock-InstalledReleaseFiles{
 $names=@('mics-only.exe','mics-only-settings.exe','mics-core-a.exe','mics-core-b.exe')
 $pending=@{}
 foreach($name in $names){
  $path=Join-Path $Root $name
  if((Test-Path -LiteralPath $path -PathType Leaf) -and (Has-InternetMark $path)){$pending[$name]=(Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash}
 }
 if(!$pending.Count){Set-UpdateStatus 'success' 'ブロック解除が必要なファイルはありません。';return}
 $core=Read-JsonFile (Join-Path $data 'core-state.json')
 $status=Read-JsonFile (Join-Path $data 'launcher-status.json')
 $versions=@($CurrentSettings,$core.active.version,$core.previous.version,$status.core_version,$status.core_a_version,$status.core_b_version)|Where-Object{Valid-Version $_}|Select-Object -Unique -First 6
 $releaseUrls=@($versions|ForEach-Object{"https://api.github.com/repos/maedandori/mics-only/releases/tags/v$_"})+@('https://api.github.com/repos/maedandori/mics-only/releases/latest')
 $done=@();$errors=0
 foreach($api in $releaseUrls){
  if(!$pending.Count){break}
  try{
   $release=Invoke-RestMethod -Uri $api -Headers $headers -TimeoutSec 30
   if($release.draft -or $release.prerelease -or $release.tag_name -notmatch '^v\d+\.\d+\.\d+$'){throw 'Not a stable release'}
   if($api -match '/tags/(v[0-9.]+)$' -and $release.tag_name -cne $Matches[1]){throw 'Release tag mismatch'}
   $zip=Join-Path $stage ('verify-'+[guid]::NewGuid().ToString('N')+'.zip')
   try{
    Download-VerifiedRelease $release 'MICS-Only-Launcher-Windows.zip' $zip
    $hashes=Read-VerifiedExeHashes $zip
    foreach($name in @($pending.Keys)){
     if($hashes[$name] -and $hashes[$name] -ieq $pending[$name]){
      $null=Unblock-VerifiedExe (Join-Path $Root $name) $hashes[$name]
      $done+=$name;$pending.Remove($name)
     }
    }
   }finally{if(Test-Path -LiteralPath $zip){Remove-Item -LiteralPath $zip -Force}}
  }catch{$errors++}
 }
 $message='解除済み: '+$(if($done.Count){$done -join ', '}else{'なし'})
 if($pending.Count){Set-UpdateStatus 'failed' ($message+' / 未確認・未解除: '+(@($pending.Keys) -join ', ')+'。公式リリースとの一致を確認できませんでした。');return}
 Set-UpdateStatus 'success' $message
}
function Probe-Version([string]$path,[string]$flag,[string]$expected){
 if($flag -notin @('--launcher-version','--settings-version')){throw 'Invalid component probe flag'}
 if(!(Valid-Version $expected)){throw 'Invalid expected component version'}
 $out=Join-Path $stage ('probe-'+[guid]::NewGuid().ToString('N')+'.txt')
 $info=New-Object Diagnostics.ProcessStartInfo
 $info.FileName=$path
 $info.Arguments=$flag+'-file "'+$out+'"'
 $info.UseShellExecute=$false
 $info.CreateNoWindow=$true
 $p=New-Object Diagnostics.Process
 $p.StartInfo=$info
 try{
  if(!$p.Start()){throw 'Version probe could not start'}
  if(!$p.WaitForExit(10000)){try{$p.Kill();$p.WaitForExit()}catch{};throw ('Version probe timed out: '+(Split-Path -Leaf $path))}
  $actual=if(Test-Path -LiteralPath $out -PathType Leaf){[IO.File]::ReadAllText($out).Trim()}else{'<no version file>'}
  if($p.ExitCode -ne 0 -or $actual -cne $expected){throw ('Component version mismatch: '+(Split-Path -Leaf $path)+' expected='+$expected+' actual='+$actual+' exit='+$p.ExitCode)}
 }finally{$p.Dispose();Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue}
}
function Replace-Component([string]$name){
 $dest=Join-Path $Root $name
 $source=Join-Path $stage $name
 $backup=Join-Path $stage ($name+'.previous')
 if(!(Test-Path -LiteralPath $dest -PathType Leaf)){throw 'Installed component missing'}
 Copy-Item -LiteralPath $dest -Destination $backup -ErrorAction Stop
 $tmp=Join-Path $Root ($name+'.component-new')
 if(Test-Path -LiteralPath $tmp){throw 'Existing replacement file; inspect manually'}
 Copy-Item -LiteralPath $source -Destination $tmp -ErrorAction Stop
 try{
  if((Get-FileHash -LiteralPath $tmp).Hash -ne (Get-FileHash -LiteralPath $source).Hash){throw 'Component copy mismatch'}
  [IO.File]::Replace($tmp,$dest,(Join-Path $stage ($name+'.swap')))
  # ReplaceFile can preserve old destination ADS. Verify the installed bytes before removing that mark.
  $null=Unblock-VerifiedExe $dest (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
 }finally{if(Test-Path -LiteralPath $tmp){Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue}}
}
function Restore-Component([string]$name){
 $backup=Join-Path $stage ($name+'.previous')
 if(!(Test-Path -LiteralPath $backup -PathType Leaf)){return}
 $dest=Join-Path $Root $name
 $tmp=Join-Path $Root ($name+'.component-restore')
 if(Test-Path -LiteralPath $tmp){throw 'Existing rollback file'}
 Copy-Item -LiteralPath $backup -Destination $tmp
 [IO.File]::Replace($tmp,$dest,(Join-Path $stage ($name+'.failed')))
}
try{
 $lock=[IO.File]::Open((Join-Path $data 'component-update.lock'),[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
 Set-UpdateStatus 'checking' '最新版を確認中…'
 $headers=@{'User-Agent'='mics-component-updater';'Accept'='application/vnd.github+json'}
 if($Component -eq 'unblock'){
  if($bootstrap){throw 'Explicit local action required'}
  $stage=Join-Path $data ('component-stage-'+[guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $stage|Out-Null
  Set-UpdateStatus 'checking' '公式リリースとファイルを照合中…'
  Unblock-InstalledReleaseFiles
  return
 }
 if($Component -eq 'web'){
  $releases=Invoke-RestMethod -Uri 'https://api.github.com/repos/maedandori/mics-only/releases?per_page=50' -Headers $headers -TimeoutSec 30
  $release=@($releases|Where-Object{!$_.draft -and $_.tag_name -match '^(web-v|mw)\d+\.\d+\.\d+$' -and @($_.assets|Where-Object name -eq 'MICS-Web.zip').Count -eq 1}|Sort-Object { [version]($_.tag_name -replace '^(web-v|mw)','') } -Descending|Select-Object -First 1)
  if($release.Count -ne 1){throw 'No published Web release'}
  $target=[string]$release[0].tag_name -replace '^(web-v|mw)',''
  $req=Join-Path $data 'web-update.request'
  if(Test-Path -LiteralPath $req){throw 'Web update already pending'}
  $tmp=Join-Path $data ('web-local-'+[guid]::NewGuid().ToString('N')+'.tmp')
  [IO.File]::WriteAllText($tmp,(@{target=$target}|ConvertTo-Json -Compress),(New-Object Text.UTF8Encoding($false)))
  try{[IO.File]::Move($tmp,$req)}finally{if(Test-Path -LiteralPath $tmp){Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue}}
  Set-UpdateStatus 'requested' "Local Web 更新を要求しました：mw$target";return
 }
 if($bootstrap){
  if($Component -ne 'all' -or !(Valid-Version $BootstrapCoreVersion) -or $RequestId -notmatch '^[0-9]+-[0-9]+$' -or $BootstrapTask -cne "MICS-Component-Bootstrap-$RequestId"){throw 'Invalid bootstrap parameters'}
  $release=Invoke-RestMethod -Uri ("https://api.github.com/repos/maedandori/mics-only/releases/tags/v"+$BootstrapCoreVersion) -Headers $headers -TimeoutSec 30
  if($release.tag_name -cne ('v'+$BootstrapCoreVersion)){throw 'Bootstrap release mismatch'}
 }else{$release=Invoke-RestMethod -Uri 'https://api.github.com/repos/maedandori/mics-only/releases/latest' -Headers $headers -TimeoutSec 30}
 if($release.prerelease -or $release.tag_name -notmatch '^v\d+\.\d+\.\d+$'){throw 'Stable Core release required'}
 $stage=Join-Path $data ('component-stage-'+[guid]::NewGuid().ToString('N'))
 New-Item -ItemType Directory -Path $stage|Out-Null
 Set-UpdateStatus 'downloading' '更新パッケージを取得・検証中…'
 $zip=Join-Path $stage 'bundle.zip'
 Download-VerifiedRelease $release 'MICS-Only-Launcher-Windows.zip' $zip
 Add-Type -AssemblyName System.IO.Compression.FileSystem
 $archive=[IO.Compression.ZipFile]::OpenRead($zip)
 try{
  foreach($name in @('component-manifest.json','mics-only.exe','mics-only-settings.exe')){
   $entries=@($archive.Entries|Where-Object FullName -ceq $name)
   if($entries.Count -ne 1 -or $entries[0].Length -le 0 -or $entries[0].Length -gt 60MB){throw 'Invalid component entry'}
   [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0],(Join-Path $stage $name),$false)
  }
 }finally{$archive.Dispose()}
 $manifest=Read-JsonFile (Join-Path $stage 'component-manifest.json')
 if(!(Valid-Version $manifest.launcher_version) -or !(Valid-Version $manifest.settings_version) -or !(Valid-Version $manifest.core_version) -or ('v'+$manifest.core_version) -cne $release.tag_name){throw 'Invalid component manifest'}
 if($bootstrap -and ($manifest.core_version -ne $BootstrapCoreVersion -or [version]$manifest.launcher_version -lt [version]'1.0.3')){throw 'Incompatible bootstrap manifest'}
 $launchStatus=Read-JsonFile (Join-Path $data 'launcher-status.json')
 $updateLauncher=$Component -in @('all','launcher')
 $updateSettings=$Component -in @('all','settings')
 if($updateLauncher -and (Valid-Version $launchStatus.launcher_version) -and [version]$launchStatus.launcher_version -ge [version]$manifest.launcher_version){$updateLauncher=$false}
 if($updateSettings){
  $installedSettings=Installed-SettingsVersion (Join-Path $Root 'mics-only-settings.exe')
  if(!$installedSettings -and (Valid-Version $CurrentSettings)){$installedSettings=$CurrentSettings}
  if(!(Needs-VersionUpdate $installedSettings $manifest.settings_version)){$updateSettings=$false}
  elseif($bootstrap -and !$installedSettings){
   if((Get-FileHash -LiteralPath (Join-Path $Root 'mics-only-settings.exe')).Hash -eq (Get-FileHash -LiteralPath (Join-Path $stage 'mics-only-settings.exe')).Hash){$updateSettings=$false}
   else{throw 'Installed Settings version unavailable; cannot guarantee no downgrade'}
  }
 }
 # The containing ZIP has already passed the official release size/SHA256 check.
 foreach($name in @('mics-only.exe','mics-only-settings.exe')){
  $file=Join-Path $stage $name
  $sig=Get-AuthenticodeSignature -LiteralPath $file
  if($sig.Status -ne 'Valid' -or !$sig.SignerCertificate -or $sig.SignerCertificate.Thumbprint -ne '75E0C9C6982A59BE9C4DABC725807A70CBF53DD3'){throw 'MAEDANDORI signature invalid or certificate not trusted'}
  $null=Unblock-VerifiedExe $file (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
 }
 if($updateLauncher){Probe-Version (Join-Path $stage 'mics-only.exe') '--launcher-version' $manifest.launcher_version}
 if($updateSettings){Probe-Version (Join-Path $stage 'mics-only-settings.exe') '--settings-version' $manifest.settings_version}
 # Do not interrupt a legacy supervisor; initial upgrade requires maintenance.
 $launchers=@(Own-Processes 'mics-only')
 if($updateLauncher -and $launchers.Count -gt 1){throw 'Multiple Launcher processes; update deferred'}
 if(!$bootstrap -and $updateLauncher -and $launchers.Count -eq 1 -and ($launchStatus.launcher_pid -ne $launchers[0].ProcessId -or !(Valid-Version $launchStatus.launcher_version) -or [version]$launchStatus.launcher_version -lt [version]'1.0.3')){throw 'Legacy Launcher must be stopped during maintenance before this first upgrade'}
 if($bootstrap){
  $legacyBootstrap=$launchStatus.launcher_version -eq '1.0.2'
  $cores=@(Own-Processes 'mics-core-a')+@(Own-Processes 'mics-core-b')
  $h=LocalHealth
  if($launchers.Count -ne 1 -or !(Valid-Version $launchStatus.launcher_version) -or [version]$launchStatus.launcher_version -lt [version]'1.0.2' -or (!$legacyBootstrap -and $launchStatus.launcher_pid -ne $launchers[0].ProcessId) -or $cores.Count -ne 1 -or $cores[0].ProcessId -ne $BootstrapCorePid -or $cores[0].ParentProcessId -ne $launchers[0].ProcessId -or !$h.ok -or $h.pid -ne $BootstrapCorePid -or $h.version -ne $BootstrapCoreVersion -or $launchStatus.phase -ne 'RUNNING' -or !$launchStatus.both_cores_synced -or $launchStatus.core_a_version -ne $BootstrapCoreVersion -or $launchStatus.core_b_version -ne $BootstrapCoreVersion){throw 'Automatic update requires healthy synchronized Core'}
  # Do not close an operator's Settings window or lose unsaved changes.
  if($updateSettings -and @(Own-Processes 'mics-only-settings').Count){
   Set-UpdateStatus 'waiting-settings' 'Settingsを閉じると自動更新します。';return
  }
 }
 if($updateSettings){
  $settings=@(Own-Processes 'mics-only-settings')
  if($settings.Count -gt 1 -or ($settings.Count -eq 1 -and $settings[0].ProcessId -ne $SettingsPid)){throw 'Close Settings before updating'}
  if($settings.Count -eq 1){
   Set-UpdateStatus 'waiting-settings' '検証が完了しました。設定画面を閉じて更新します。'
   if(!(Wait-OwnExit $SettingsPid 120)){throw 'Settings still open'}
   $settingsClosed=$true
  }
 }
 if($updateLauncher){
  $wasRunning=$launchers.Count -eq 1;$wasActive=$false
  if($wasRunning){
   $h=LocalHealth;$wasActive=$h.mode -eq 'ACTIVE'
   if(!$h.ok -or $h.mode -notin @('ACTIVE','STANDBY','MIRROR_ONLY')){throw 'Core not ready; update deferred'}
   if($legacyBootstrap){
    $oldLauncher=$launchers[0]
    $cores=@(Own-Processes 'mics-core-a')+@(Own-Processes 'mics-core-b')
    $s=Read-JsonFile (Join-Path $data 'launcher-status.json')
    if($cores.Count -ne 1 -or $cores[0].ProcessId -ne $BootstrapCorePid -or $cores[0].ParentProcessId -ne $oldLauncher.ProcessId -or $h.pid -ne $BootstrapCorePid -or $h.version -ne $BootstrapCoreVersion -or $s.launcher_version -ne '1.0.2' -or $s.phase -ne 'RUNNING' -or !$s.both_cores_synced -or $s.core_a_version -ne $BootstrapCoreVersion -or $s.core_b_version -ne $BootstrapCoreVersion){throw 'Bootstrap requires a healthy synchronized Core'}
    $drainFile=Join-Path $data 'component-bootstrap-drain.json'
    $ackFile=Join-Path $data 'component-bootstrap-drained.json'
    $request=@{id=$RequestId;core_pid=$BootstrapCorePid;launcher_pid=[int]$oldLauncher.ProcessId;issued_at_ms=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()}|ConvertTo-Json -Compress
    # A crashed helper may have left an expired request. Never touch a live one.
    if(Test-Path -LiteralPath $drainFile){
     $prior=Read-JsonFile $drainFile
     if($prior.id -match '^[0-9]+-[0-9]+$' -and $prior.issued_at_ms -gt 0 -and ([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()-[long]$prior.issued_at_ms) -gt 180000){
      Remove-Item -LiteralPath $drainFile -Force -ErrorAction Stop
     }else{throw 'Existing bootstrap drain request'}
    }
    $tmp=$drainFile+'.'+$RequestId+'.tmp'
    [IO.File]::WriteAllText($tmp,$request,(New-Object Text.UTF8Encoding($false)))
    try{[IO.File]::Move($tmp,$drainFile)}finally{if(Test-Path -LiteralPath $tmp){Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue}}
    $drained=$false
    for($i=0;$i -lt 120;$i++){
     $ack=Read-JsonFile $ackFile
     if($ack.id -ceq $RequestId -and $ack.core_pid -eq $BootstrapCorePid -and $ack.launcher_pid -eq $oldLauncher.ProcessId){$drained=$true;break}
     if(-not (Get-Process -Id $BootstrapCorePid -ErrorAction SilentlyContinue)){break}
     Start-Sleep -Seconds 1
    }
    if(!$drained){throw 'Core did not acknowledge safe Firebird shutdown'}
    # Revalidate exact installation, process identity and request immediately.
    $current=@(Own-Processes 'mics-only')
    $cores=@(Own-Processes 'mics-core-a')+@(Own-Processes 'mics-core-b')
    if($current.Count -ne 1 -or $current[0].ProcessId -ne $oldLauncher.ProcessId -or $current[0].CreationDate -ne $oldLauncher.CreationDate -or $cores.Count -ne 1 -or $cores[0].ProcessId -ne $BootstrapCorePid -or $cores[0].ParentProcessId -ne $oldLauncher.ProcessId){throw 'Bootstrap process identity changed'}
    if(@(Own-Processes 'mics-only-settings').Count){throw 'Settings reopened; bootstrap deferred'}
    # The legacy supervisor has no cooperative shutdown command. Terminate it
    # ONLY after the new Core has closed Firebird and stopped issuing queries.
    Stop-Process -Id $oldLauncher.ProcessId -Force -ErrorAction Stop
    $legacyStopped=$true
    if(!(Wait-OwnExit $oldLauncher.ProcessId 15) -or !(Wait-OwnExit $BootstrapCorePid 15)){throw 'Legacy processes did not exit'}
   }else{
   $shutdown=Join-Path $data 'launcher-drain.request'
   $pidText=[string]$launchers[0].ProcessId
   $stream=[IO.File]::Open($shutdown,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
   try{$b=[Text.Encoding]::ASCII.GetBytes($pidText);$stream.Write($b,0,$b.Length)}finally{$stream.Dispose()}
   try{if(!(Wait-OwnExit $launchers[0].ProcessId 300)){throw 'Launcher did not drain; update deferred'};$legacyStopped=$true}
   finally{if((Test-Path -LiteralPath $shutdown) -and (Get-Content -LiteralPath $shutdown -Raw).Trim() -eq $pidText){Remove-Item -LiteralPath $shutdown -Force -ErrorAction SilentlyContinue}}
   }
  }
  if(@(Own-Processes 'mics-core-a').Count -or @(Own-Processes 'mics-core-b').Count -or @(Own-Processes 'mics-only').Count){throw 'Old Core/Launcher still running; update deferred'}
  $candidate=$null
  try{
   Replace-Component 'mics-only.exe'
   if($wasRunning){
    $candidate=Start-Process -FilePath (Join-Path $Root 'mics-only.exe') -WorkingDirectory $Root -PassThru
    if(!(Test-Launcher $candidate.Id $manifest.launcher_version $wasActive)){throw 'Launcher readiness failed'}
   }
  }catch{
   $keepStage=$true
   if($candidate -and !$candidate.HasExited){
    # Never force-kill a candidate that may now own the Firebird lease.
    $candidateStatus=Read-JsonFile (Join-Path $data 'launcher-status.json')
    if($candidateStatus.launcher_pid -eq $candidate.Id){
     $shutdown=Join-Path $data 'launcher-drain.request'
     if(!(Test-Path -LiteralPath $shutdown)){
      [IO.File]::WriteAllText($shutdown,[string]$candidate.Id)
      try{$null=Wait-OwnExit $candidate.Id 180}finally{if((Test-Path -LiteralPath $shutdown) -and (Get-Content -LiteralPath $shutdown -Raw).Trim() -eq [string]$candidate.Id){Remove-Item -LiteralPath $shutdown -Force -ErrorAction SilentlyContinue}}
     }
    }
    if(!$candidate.HasExited){throw 'Candidate still running; safe rollback deferred, backup retained'}
   }
   Restore-Component 'mics-only.exe'
   if($wasRunning -and @(Own-Processes 'mics-only').Count -eq 0){Start-Process -FilePath (Join-Path $Root 'mics-only.exe') -WorkingDirectory $Root;$legacyStopped=$false}
   throw
  }
 }
 if($updateSettings){
  if(@(Own-Processes 'mics-only-settings').Count){Set-UpdateStatus 'waiting-settings' 'Settingsを閉じると自動更新します。';return}
  $candidate=$null
  try{
   Replace-Component 'mics-only-settings.exe'
   if($settingsClosed){
    $candidate=Start-Process -FilePath (Join-Path $Root 'mics-only-settings.exe') -WorkingDirectory $Root -PassThru
    Start-Sleep -Seconds 5
    if($candidate.HasExited){throw 'Settings startup failed'}
   }
  }catch{
   $keepStage=$true
   if($candidate -and !$candidate.HasExited){Stop-Process -Id $candidate.Id -Force -ErrorAction SilentlyContinue;$null=$candidate.WaitForExit(15000)}
   Restore-Component 'mics-only-settings.exe'
   if($settingsClosed -and @(Own-Processes 'mics-only-settings').Count -eq 0){Start-Process -FilePath (Join-Path $Root 'mics-only-settings.exe') -WorkingDirectory $Root}
   throw
  }
 }
 if($bootstrap){
  $installed=Get-Item -LiteralPath (Join-Path $Root 'mics-only-settings.exe')
  $finalLauncher=Read-JsonFile (Join-Path $data 'launcher-status.json')
  $receipt=@{core_version=$BootstrapCoreVersion;launcher_version=$finalLauncher.launcher_version;settings_size=$installed.Length;settings_modified_filetime=$installed.LastWriteTimeUtc.ToFileTimeUtc()}|ConvertTo-Json -Compress
  [IO.File]::WriteAllText((Join-Path $data 'component-auto-completed.json'),$receipt,(New-Object Text.UTF8Encoding($false)))
  Set-UpdateStatus 'success' 'Launcher・Settings・Core A/B の確認が完了しました。'
 }elseif($Component -eq 'all'){
  [IO.File]::WriteAllText((Join-Path $data 'core-update.request'),'settings-bundle')
  Set-UpdateStatus 'requested' 'Launcher・Settings の確認が完了しました。Core A/B 更新を要求しました。'
 }else{Set-UpdateStatus 'success' '更新が完了しました（最新版の場合は変更なし）。'}
}catch{
 if($lock){Set-UpdateStatus 'failed' $_.Exception.Message}
 if($legacyStopped){try{if(@(Own-Processes 'mics-only').Count -eq 0 -and @(Own-Processes 'mics-core-a').Count -eq 0 -and @(Own-Processes 'mics-core-b').Count -eq 0){Start-Process -FilePath (Join-Path $Root 'mics-only.exe') -WorkingDirectory $Root}}catch{}}

 if($settingsClosed){try{if(@(Own-Processes 'mics-only-settings').Count -eq 0){Start-Process -FilePath (Join-Path $Root 'mics-only-settings.exe') -WorkingDirectory $Root}}catch{}}
}finally{
 if($bootstrap -and $drainFile){
  $owned=Read-JsonFile $drainFile
  if($owned.id -ceq $RequestId){Remove-Item -LiteralPath $drainFile -Force -ErrorAction SilentlyContinue}
  $ackFile=Join-Path $data 'component-bootstrap-drained.json';$ack=Read-JsonFile $ackFile
  if($ack.id -ceq $RequestId){Remove-Item -LiteralPath $ackFile -Force -ErrorAction SilentlyContinue}
 }
 if($bootstrap -and $RequestId -match '^[0-9]+-[0-9]+$' -and $BootstrapTask -ceq "MICS-Component-Bootstrap-$RequestId"){Unregister-ScheduledTask -TaskName $BootstrapTask -Confirm:$false -ErrorAction SilentlyContinue}
 if($stage -and !$keepStage){Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue}
 if($lock){$lock.Dispose()}
 # Only remove this exact generated helper, never the source or an arbitrary file.
 if($PSCommandPath -and (Split-Path -Parent $PSCommandPath) -ieq $data -and (Split-Path -Leaf $PSCommandPath) -match '^component-helper-[0-9]+-[0-9]+\.ps1$'){
  Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
 }
}
