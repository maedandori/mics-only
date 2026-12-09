$ErrorActionPreference='Stop'
# Extract only the production helper functions. Do not start its installer,
# network requests, Task Scheduler or real Launcher/Core processes in CI.
$tokens=$null;$errors=$null
$ast=[System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path (Join-Path $PSScriptRoot 'component-update.ps1')),[ref]$tokens,[ref]$errors)
if($errors.Count){throw 'Component helper syntax failed'}
$names=@('Replace-Component','Restore-Component','Set-UpdateStatus','Read-JsonFile')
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
 $statusPath=Join-Path $Root 'status.json';$RequestId='123-456';$Component='all';$SettingsPid=0
 Set-UpdateStatus 'checking' 'test first'
 Set-UpdateStatus 'waiting-settings' 'test second'
 $s=Read-JsonFile $statusPath
 if($s.id -ne $RequestId -or $s.status -ne 'waiting-settings'){throw 'Atomic status replacement failed'}
 Write-Host 'COMPONENT_UPDATE_REPLACEMENT_ROLLBACK_OK'
}finally{Remove-Item -LiteralPath $Root -Recurse -Force}
