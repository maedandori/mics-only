param([switch]$VerifyBuiltExecutables,[string]$ExpectedCore='')
$ErrorActionPreference='Stop'
# Extract only the production helper functions. Do not start its installer,
# network requests, Task Scheduler or real Launcher/Core processes in CI.
$tokens=$null;$errors=$null
$ast=[System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path (Join-Path $PSScriptRoot 'component-update.ps1')),[ref]$tokens,[ref]$errors)
if($errors.Count){throw 'Component helper syntax failed'}
$names=@('Replace-Component','Restore-Component','Set-UpdateStatus','Read-JsonFile','Valid-Version','Installed-SettingsVersion','Needs-VersionUpdate','Probe-Version','Get-SafeExe','Has-InternetMark','Unblock-VerifiedExe','Read-VerifiedExeHashes')
foreach($name in $names){
 $fn=@($ast.FindAll({param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq $name},$true))
 if($fn.Count -ne 1){throw "Missing unique helper function: $name"}
 . ([scriptblock]::Create($fn[0].Extent.Text))
}
$Root=Join-Path ([IO.Path]::GetTempPath()) ('mics-component-test-'+[guid]::NewGuid().ToString('N'))
$stage=Join-Path $Root 'stage'
[IO.Directory]::CreateDirectory($stage)|Out-Null
try{
 $old=Join-Path $Root 'mics-only.exe'
 [IO.File]::WriteAllText($old,'old launcher')
 [IO.File]::WriteAllText((Join-Path $stage 'mics-only.exe'),'new launcher')
 [IO.File]::WriteAllText((Join-Path $Root 'mics.ini'),'preserve config')
 Replace-Component 'mics-only.exe'
 if([IO.File]::ReadAllText($old) -ne 'new launcher'){throw 'Replacement failed'}
 if([IO.File]::ReadAllText((Join-Path $stage 'mics-only.exe.previous')) -ne 'old launcher'){throw 'Backup lost'}
 Restore-Component 'mics-only.exe'
 if([IO.File]::ReadAllText($old) -ne 'old launcher'){throw 'Rollback failed'}
 if([IO.File]::ReadAllText((Join-Path $Root 'mics.ini')) -ne 'preserve config'){throw 'Configuration changed'}
 # Actual NTFS mark regression: a mismatch must preserve the mark, a verified
 # match may remove only that stream without changing bytes or unrelated files.
 $verified=Join-Path $Root 'mics-core-a.exe'
 $unknown=Join-Path $Root 'other.exe'
 [IO.File]::WriteAllText($verified,'verified content')
 [IO.File]::WriteAllText($unknown,'unrelated content')
 foreach($file in @($verified,$unknown)){Set-Content -LiteralPath $file -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=3" -Encoding ascii}
 $hash=(Get-FileHash -LiteralPath $verified -Algorithm SHA256).Hash
 $refused=$false
 try{$null=Unblock-VerifiedExe $verified ('0'*64)}catch{$refused=$true}
 if(!$refused -or !(Has-InternetMark $verified)){throw 'Unverified file was unblocked'}
 if(!(Unblock-VerifiedExe $verified $hash) -or (Has-InternetMark $verified)){throw 'Verified file mark was not removed'}
 if((Get-FileHash -LiteralPath $verified -Algorithm SHA256).Hash -ne $hash -or !(Has-InternetMark $unknown)){throw 'Unblock altered file content or unrelated mark'}
 if(Unblock-VerifiedExe $verified $hash){throw 'Already clean file falsely reported as unblocked'}
 Add-Type -AssemblyName System.IO.Compression
 Add-Type -AssemblyName System.IO.Compression.FileSystem
 $zip=Join-Path $stage 'test.zip'
 $archive=[IO.Compression.ZipFile]::Open($zip,[IO.Compression.ZipArchiveMode]::Create)
 try{
  foreach($file in @($verified,$unknown)){[IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,$file,(Split-Path -Leaf $file))|Out-Null}
 }finally{$archive.Dispose()}
 $hashes=Read-VerifiedExeHashes $zip
 if($hashes.Count -ne 1 -or $hashes['mics-core-a.exe'] -ine $hash -or $hashes.ContainsKey('other.exe')){throw 'Unblock verification ZIP allowlist failed'}
 Write-Host 'VERIFIED_EXE_UNBLOCK_OK'
 $statusPath=Join-Path $Root 'status.json';$RequestId='123-456';$Component='all';$SettingsPid=0
 Set-UpdateStatus 'checking' 'test first'
 Set-UpdateStatus 'waiting-settings' 'test second'
 $s=Read-JsonFile $statusPath
 if($s.id -ne $RequestId -or $s.status -ne 'waiting-settings'){throw 'Atomic status replacement failed'}
 if(!(Needs-VersionUpdate '0.2.87' '0.2.88')){throw 'Older Settings was skipped'}
 if(Needs-VersionUpdate '0.2.88' '0.2.88'){throw 'Current Settings unnecessarily replaced'}
 if(Needs-VersionUpdate '0.2.89' '0.2.88'){throw 'Downgrade permitted'}
 if(!(Needs-VersionUpdate '1.0.3' '1.0.4')){throw 'Modern Launcher was skipped'}
 if($VerifyBuiltExecutables){
  $repo=Split-Path -Parent $PSScriptRoot
  $launcher=Join-Path $repo 'target/release/mics-only.exe'
  $settings=Join-Path $repo 'settings-tauri/target/release/mics-only-settings.exe'
  $expectedLauncher='1.0.7'
  Probe-Version $launcher '--launcher-version' $expectedLauncher
  Probe-Version $settings '--settings-version' $ExpectedCore
  # Wrong version must fail, rather than accepting an empty file or exit code alone.
  $rejected=$false
  try{Probe-Version $launcher '--launcher-version' '99.99.99'}catch{if($_.Exception.Message -match ('expected=99\.99\.99 actual='+[regex]::Escape($expectedLauncher)+' exit=0')){$rejected=$true}else{throw}}
  if(!$rejected){throw 'Version probe accepted wrong EXE version'}
  if((Installed-SettingsVersion $settings) -ne $ExpectedCore){throw 'Built Settings PE version does not match release'}
  Write-Host 'COMPONENT_REAL_EXE_PROBES_OK'
 }
 Write-Host 'COMPONENT_UPDATE_REPLACEMENT_ROLLBACK_OK'
}finally{Remove-Item -LiteralPath $Root -Recurse -Force}
