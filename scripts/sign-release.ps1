param([string]$CertificatePath = 'C:\CodeSigning\MAEDANDORI-Runner.cer',[switch]$PreflightOnly)
$ErrorActionPreference = 'Stop'
$thumb = '75E0C9C6982A59BE9C4DABC725807A70CBF53DD3'
$cert = Get-Item "Cert:\LocalMachine\My\$thumb"
$public = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($CertificatePath)
if (!$cert.HasPrivateKey -or $cert.NotAfter -le (Get-Date) -or $public.Thumbprint -ne $thumb) { throw 'Signing certificate unavailable or mismatch' }
if (!(Test-Path "Cert:\LocalMachine\Root\$thumb") -or !(Test-Path "Cert:\LocalMachine\TrustedPublisher\$thumb")) { throw 'Signing certificate not trusted on release runner' }
$tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Recurse -Filter signtool.exe -File | Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } | Sort-Object FullName -Descending | Select-Object -First 1
if (!$tool) { throw 'SignTool x64 missing' }
# Verify access to the existing private key in the service account without exporting it.
$rsa=[System.Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPrivateKey($cert)
if(!$rsa){throw 'Signing RSA private key unavailable to runner service'}
try{
    $probe=[System.Text.Encoding]::UTF8.GetBytes('MICS signing preflight')
    $signature=$rsa.SignData($probe,[System.Security.Cryptography.HashAlgorithmName]::SHA256,[System.Security.Cryptography.RSASignaturePadding]::Pkcs1)
    if(!$rsa.VerifyData($probe,$signature,[System.Security.Cryptography.HashAlgorithmName]::SHA256,[System.Security.Cryptography.RSASignaturePadding]::Pkcs1)){throw 'Signing key self-test failed'}
}finally{$rsa.Dispose()}
if($PreflightOnly){Write-Host 'SIGNING_PREFLIGHT_OK';return}
foreach ($path in @('target/release/mics-only.exe','target/release/mics-core.exe','settings-tauri/target/release/mics-only-settings.exe')) {
    $exe = (Resolve-Path -LiteralPath $path).Path
    & $tool.FullName sign /sm /s My /sha1 $thumb /fd SHA256 $exe
    if ($LASTEXITCODE -ne 0) { throw "Signing failed: $path" }
    & $tool.FullName verify /pa $exe
    if ($LASTEXITCODE -ne 0) { throw "Verification failed: $path" }
    $sig = Get-AuthenticodeSignature -LiteralPath $exe
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Thumbprint -ne $thumb) { throw "Unexpected signature: $path" }
}
