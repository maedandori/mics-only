$ErrorActionPreference='Stop'
# Extract the actual embedded RT_MANIFEST resource; a source XML file alone is insufficient.
$mt=Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Recurse -Filter mt.exe -File | Where-Object {$_.FullName -match '\\x64\\mt\.exe$'} | Sort-Object FullName -Descending | Select-Object -First 1
if(!$mt){throw 'Windows SDK mt.exe is required'}
$bins=@('target/release/mics-only.exe','target/release/mics-core.exe','target/release/mics-only-settings.exe','settings-tauri/target/release/mics-only-settings.exe')
foreach($bin in $bins){
 $exe=(Resolve-Path -LiteralPath $bin).Path
 $out=Join-Path $env:TEMP ('mics-manifest-'+[guid]::NewGuid().ToString('N')+'.xml')
 try{
  & $mt.FullName "-inputresource:$exe;#1" "-out:$out"
  if($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $out)){throw "Manifest extraction failed: $bin"}
  [xml]$xml=Get-Content -LiteralPath $out -Raw
  $levels=@($xml.SelectNodes("//*[local-name()='requestedExecutionLevel']"))
  if($levels.Count -ne 1 -or $levels[0].level -cne 'asInvoker' -or $levels[0].uiAccess -cne 'false'){throw "Unsafe or missing execution level: $bin"}
  Write-Host "AS_INVOKER_OK $bin"
 }finally{Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue}
}
