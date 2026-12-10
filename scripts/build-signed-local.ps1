# Local signed build only: no runner, no production update, no upload.
[CmdletBinding()]
param([switch]$ValidateOnly)
$ErrorActionPreference='Stop'
$repo=Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
  if (!$ValidateOnly) {
  if ((Get-Service -Name 'actions.runner.maedandori-mics-only.HONSYA163-SIGNING' -ErrorAction SilentlyContinue).Status -eq 'Running') { throw 'Stop the GitHub signing runner before local build' }
  foreach($p in @('dist','release-package','core-package','target','settings-tauri/target','local-vue/node_modules')){
    if(Test-Path -LiteralPath $p){throw "Use a fresh checkout: $p already exists"}
  }
  if ((git status --porcelain) -or $LASTEXITCODE -ne 0){throw 'Use a clean, reviewed checkout'}
  }
  $v='0.2.92'
  if (!(Select-String -Path Cargo.toml -Pattern '^version = "0\.2\.92"$')){throw 'Unexpected Core version'}
  if ((Get-Content local-vue/package.json -Raw -Encoding UTF8|ConvertFrom-Json).version -ne $v -or (Get-Content settings-tauri/tauri.conf.json -Raw -Encoding UTF8|ConvertFrom-Json).version -ne $v){throw 'Version mismatch'}
  if ($ValidateOnly) { Write-Host 'LOCAL_BUILD_PREFLIGHT_OK'; return }
  node scripts/test-release-signature-contract.mjs
  if($LASTEXITCODE -ne 0){throw 'Signature contract failed'}
  node scripts/test-settings-update-menu.mjs
  if($LASTEXITCODE -ne 0){throw 'Settings UI contract failed'}
  Push-Location local-vue
  try{
    npm install --no-audit --no-fund
    if($LASTEXITCODE -ne 0){throw 'npm install failed'}
    npm run build
    if($LASTEXITCODE -ne 0){throw 'Web build failed'}
  }finally{Pop-Location}
  cargo build --release
  if($LASTEXITCODE -ne 0){throw 'Core/Launcher build failed'}
  cargo build --release --manifest-path settings-tauri/Cargo.toml
  if($LASTEXITCODE -ne 0){throw 'Tauri build failed'}
  ./scripts/test-exe-manifests.ps1
  ./scripts/sign-release.ps1
  New-Item -ItemType Directory -Force -Path release-package | Out-Null
  Copy-Item target/release/mics-only.exe release-package/
  Copy-Item target/release/mics-core.exe release-package/mics-core-a.exe
  Copy-Item target/release/mics-core.exe release-package/mics-core-b.exe
  Copy-Item settings-tauri/target/release/mics-only-settings.exe release-package/
  Copy-Item mics.ini.example release-package/
  Copy-Item README.md release-package/
  Copy-Item C:/CodeSigning/MAEDANDORI-Runner.cer release-package/
  Get-ChildItem release-package/*.exe | ForEach-Object { $sig = Get-AuthenticodeSignature -LiteralPath $_.FullName; if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Thumbprint -ne '75E0C9C6982A59BE9C4DABC725807A70CBF53DD3') { throw 'Packaged signature invalid' } }
  Copy-Item www -Destination release-package/www -Recurse
  New-Item -ItemType Directory -Force -Path dist | Out-Null
  $v = '0.2.92'
  @{launcher_version='1.0.8';settings_version=$v;core_version=$v} | ConvertTo-Json -Compress | Set-Content release-package/component-manifest.json -Encoding utf8
  Compress-Archive -Path release-package/* -DestinationPath dist/MICS-Only-Launcher-Windows.zip -Force
  New-Item -ItemType Directory -Force -Path core-package/www | Out-Null
  Copy-Item target/release/mics-core.exe core-package/
  Copy-Item C:/CodeSigning/MAEDANDORI-Runner.cer core-package/
  Copy-Item "www/vue-v0.2.92" core-package/www/ -Recurse
  Compress-Archive -Path core-package/* -DestinationPath dist/MICS-Core-Windows.zip -Force
  if (!(Test-Path release-package/mics-core-a.exe) -or !(Test-Path release-package/mics-core-b.exe)) { throw 'Missing initial Core A/B' }
  if ((Get-FileHash release-package/mics-core-a.exe -Algorithm SHA256).Hash -ne (Get-FileHash release-package/mics-core-b.exe -Algorithm SHA256).Hash) { throw 'Initial Core A/B differ' }
  if (!(Test-Path core-package/mics-core.exe)) { throw 'Missing standalone Core' }
  Copy-Item C:/CodeSigning/MAEDANDORI-Runner.cer dist/
  Get-ChildItem dist/*.zip | ForEach-Object { '{0}  {1}' -f (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $_.Name } | Set-Content dist/SHA256SUMS.txt -Encoding ascii
  $check=Join-Path $repo 'dist/verify'
  New-Item -ItemType Directory -Path $check | Out-Null
  try {
    foreach($archive in @('MICS-Only-Launcher-Windows.zip','MICS-Core-Windows.zip')){
      $dest=Join-Path $check $archive
      Expand-Archive -LiteralPath (Join-Path 'dist' $archive) -DestinationPath $dest
      $expected=if($archive -eq 'MICS-Core-Windows.zip'){@('mics-core.exe')}else{@('mics-only.exe','mics-only-settings.exe','mics-core-a.exe','mics-core-b.exe')}
      foreach($name in $expected){
        $sig=Get-AuthenticodeSignature -LiteralPath (Join-Path $dest $name)
        if($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Thumbprint -ne '75E0C9C6982A59BE9C4DABC725807A70CBF53DD3'){throw "Invalid archive signature: $name"}
      }
    }
  } finally { Remove-Item -LiteralPath $check -Recurse -Force }
  Write-Host 'LOCAL_SIGNED_BUILD_OK (not published)' 
  Get-ChildItem dist | Select-Object Name,Length
}finally{Pop-Location}
