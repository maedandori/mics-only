# Local signed build only: no runner, no production update, no upload.
[CmdletBinding()]
param([switch]$ValidateOnly,[string]$ExpectedVersion)
# ValidateOnly is read-only and derives the version from the repository.
# Actual local signing requires the operator's explicit expected release version.
$ErrorActionPreference='Stop'
if (!$ValidateOnly -and !$ExpectedVersion) { throw 'Specify -ExpectedVersion for the reviewed release before local signing' }
if ($ExpectedVersion -and $ExpectedVersion -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw 'Invalid expected release version' }
function Read-PackageVersion([string]$path) {
  $raw=Get-Content -LiteralPath $path -Raw -Encoding UTF8
  $package=[regex]::Match($raw,'(?ms)^\[package\][ \t]*\r?\n(?<body>.*?)(?=^\[|\z)')
  if (!$package.Success) { throw "Missing package section: $path" }
  $body=$package.Groups['body'].Value
  $decl=[regex]::Matches($body,'(?m)^[ \t]*version[ \t]*=')
  $version=[regex]::Match($body,'(?m)^[ \t]*version[ \t]*=[ \t]*"([0-9]+\.[0-9]+\.[0-9]+)"[ \t]*\r?$')
  if ($decl.Count -ne 1 -or !$version.Success) { throw "Invalid package version: $path" }
  return $version.Groups[1].Value
}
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
  $v=Read-PackageVersion 'Cargo.toml'
  $settingsVersion=Read-PackageVersion 'settings-tauri/Cargo.toml'
  $frontend=(Get-Content local-vue/package.json -Raw -Encoding UTF8|ConvertFrom-Json).version
  $tauri=(Get-Content settings-tauri/tauri.conf.json -Raw -Encoding UTF8|ConvertFrom-Json).version
  if ($settingsVersion -cne $v -or $frontend -cne $v -or $tauri -cne $v) { throw 'Version mismatch: Core, Settings, frontend and Tauri must match' }
  if ($ExpectedVersion -and $v -cne $ExpectedVersion) { throw 'Unexpected Core version' }
  if ($ValidateOnly) { Write-Host "LOCAL_BUILD_PREFLIGHT_OK version=$v"; return }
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
  @{launcher_version='1.0.9';settings_version=$v;core_version=$v} | ConvertTo-Json -Compress | Set-Content release-package/component-manifest.json -Encoding utf8
  Compress-Archive -Path release-package/* -DestinationPath dist/MICS-Only-Launcher-Windows.zip -Force
  New-Item -ItemType Directory -Force -Path core-package/www | Out-Null
  Copy-Item target/release/mics-core.exe core-package/
  Copy-Item C:/CodeSigning/MAEDANDORI-Runner.cer core-package/
  Copy-Item "www/vue-v$v" core-package/www/ -Recurse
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
