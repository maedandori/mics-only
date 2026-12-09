# Local pilot only: never publish, install trust, or modify running agents.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$InputZip,
    [string]$ThumbprintFile = 'C:\CodeSigning\thumbprint.txt',
    [string]$OutputDirectory = 'C:\CodeSigning\pilot',
    [string]$SignToolPath
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$inputFile = (Resolve-Path -LiteralPath $InputZip).ProviderPath
if ((Get-Item -LiteralPath $inputFile).Extension -ne '.zip') { throw 'Expected a portable ZIP' }
$thumb = (Get-Content -LiteralPath $ThumbprintFile -Raw).Trim().ToUpperInvariant()
if ($thumb -notmatch '^[0-9A-F]{40}$') { throw 'Invalid certificate thumbprint' }
$cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$thumb"
if (!$cert.HasPrivateKey -or $cert.NotBefore -gt (Get-Date) -or $cert.NotAfter -le (Get-Date)) { throw 'Signing certificate or private key is unavailable' }
if (!($cert.EnhancedKeyUsageList | Where-Object { $_.ObjectId -eq '1.3.6.1.5.5.7.3.3' })) { throw 'Certificate does not allow code signing' }
if (!$SignToolPath) {
    $sdk = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Windows Kits\10\bin'
    $tool = Get-ChildItem -LiteralPath $sdk -Recurse -Filter signtool.exe -File | Where-Object { $_.Directory.Name -eq 'x64' } | Sort-Object FullName -Descending | Select-Object -First 1
    if (!$tool) { throw 'Install Windows SDK Signing Tools or supply -SignToolPath' }
    $SignToolPath = $tool.FullName
}
$SignToolPath = (Resolve-Path -LiteralPath $SignToolPath).ProviderPath
$run = Join-Path $OutputDirectory ([guid]::NewGuid().ToString('N'))
$stage = Join-Path $run 'stage'
$out = Join-Path $run 'MICS-Only-Launcher-Windows-LOCAL-PILOT.zip'
New-Item -ItemType Directory -Path $stage -Force | Out-Null
try {
    Expand-Archive -LiteralPath $inputFile -DestinationPath $stage
    $names = @('mics-only.exe','mics-core-a.exe','mics-core-b.exe','mics-only-settings.exe')
    $actual = @(Get-ChildItem -LiteralPath $stage -Recurse -File -Filter '*.exe')
    if ($actual.Count -ne $names.Count) { throw 'Unexpected executable inventory in portable ZIP' }
    foreach ($name in $names) {
        if (!(Test-Path -LiteralPath (Join-Path $stage $name) -PathType Leaf)) { throw "Missing $name" }
    }
    $a = Join-Path $stage 'mics-core-a.exe'
    $b = Join-Path $stage 'mics-core-b.exe'
    if ((Get-FileHash -LiteralPath $a).Hash -ne (Get-FileHash -LiteralPath $b).Hash) { throw 'Input Core A/B differ' }
    foreach ($name in @('mics-only.exe','mics-core-a.exe','mics-only-settings.exe')) {
        $file = Join-Path $stage $name
        & $SignToolPath sign /sha1 $thumb /s My /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $file
        if ($LASTEXITCODE -ne 0) { throw "Signing failed: $name" }
    }
    # Timestamped signing can produce different bytes; copy one signed Core.
    Copy-Item -LiteralPath $a -Destination $b -Force
    foreach ($name in $names) {
        $file = Join-Path $stage $name
        & $SignToolPath verify /pa /all /tw /v $file
        if ($LASTEXITCODE -ne 0) { throw "SignTool verification failed: $name" }
        $sig = Get-AuthenticodeSignature -LiteralPath $file
        if ($sig.Status -ne 'Valid' -or !$sig.SignerCertificate -or $sig.SignerCertificate.Thumbprint -ne $thumb -or !$sig.TimeStamperCertificate) { throw "Authenticode verification failed: $name ($($sig.Status))" }
        Write-Host "SIGNATURE_VALID $name"
    }
    if ((Get-FileHash -LiteralPath $a).Hash -ne (Get-FileHash -LiteralPath $b).Hash) { throw 'Signed Core A/B differ' }
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $out
    $hash = (Get-FileHash -LiteralPath $out -Algorithm SHA256).Hash
    "$hash  $(Split-Path -Leaf $out)" | Set-Content -LiteralPath "$out.sha256" -Encoding ASCII
    Write-Host "LOCAL_PILOT_OK $out"
    Write-Host "SHA256 $hash"
} catch {
    Remove-Item -LiteralPath $out,"$out.sha256" -Force -ErrorAction SilentlyContinue
    throw
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}
