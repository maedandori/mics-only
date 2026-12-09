param([string]$Root,[string]$Id,[int]$CorePid,[string]$CoreVersion)
$ErrorActionPreference='Stop'
$data=Join-Path $Root 'data'
$helper=Join-Path $data ("component-helper-$Id.ps1")
$name="MICS-Component-Bootstrap-$Id"
$registered=$false
try{
 if($Id -notmatch '^[0-9]+-[0-9]+$' -or $CoreVersion -notmatch '^\d+\.\d+\.\d+$' -or $CorePid -le 0){throw 'Invalid bootstrap identity'}
 if(!(Test-Path -LiteralPath $helper -PathType Leaf)){throw 'Bootstrap helper missing'}
 $user=[Security.Principal.WindowsIdentity]::GetCurrent().Name
 $args="-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$helper`" -Root `"$Root`" -Component all -RequestId $Id -BootstrapCorePid $CorePid -BootstrapCoreVersion $CoreVersion -BootstrapTask $name"
 $action=New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -Argument $args
 $principal=New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
 $settings=New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Minutes 20) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
 Register-ScheduledTask -TaskName $name -Action $action -Principal $principal -Settings $settings -ErrorAction Stop|Out-Null
 $registered=$true
 Start-ScheduledTask -TaskName $name -ErrorAction Stop
}catch{
 if($registered){Unregister-ScheduledTask -TaskName $name -Confirm:$false -ErrorAction SilentlyContinue}
 Remove-Item -LiteralPath $helper -Force -ErrorAction SilentlyContinue
 try{
  [IO.File]::WriteAllText((Join-Path $data 'component-bootstrap-error.log'),$_.Exception.Message)
  $lock=[IO.File]::Open((Join-Path $data 'component-update.lock'),[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
  try{
   $status=Join-Path $data 'component-update-status.json'
   $tmp=$status+'.'+$Id+'.tmp'
   $value=@{id=$Id;component='all';status='failed';message=('Task Scheduler: '+$_.Exception.Message);settings_pid=0}|ConvertTo-Json -Compress
   [IO.File]::WriteAllText($tmp,$value,(New-Object Text.UTF8Encoding($false)))
   if(Test-Path -LiteralPath $status){[IO.File]::Replace($tmp,$status,($status+'.old'));Remove-Item -LiteralPath ($status+'.old') -Force -ErrorAction SilentlyContinue}else{[IO.File]::Move($tmp,$status)}
  }finally{$lock.Dispose()}
 }catch{}
}finally{Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue}
