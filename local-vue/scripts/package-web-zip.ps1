# Create a portable ZIP using explicit forward-slash entry names.
# Keep the validation contract aligned with src/web_update.rs.
param(
 [Parameter(Mandatory=$true)][string]$Version,
 [string]$Source = 'web-package',
 [string]$Destination = 'MICS-Web.zip'
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Assert-WebEntry([string]$Name) {
 if ($Name -notmatch '^[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*/?$' -or
     $Name -match '(^|/)\.{1,2}(/|$)' -or
     $Name -match '(^|/)(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(\.|/|$)' -or
     $Name -match '[. ](/|$)') { throw "Invalid ZIP entry: $Name" }
 if (!$Name.EndsWith('/') -and $Name -notmatch '\.(html|js|css|json|svg|png|jpg|jpeg|webp|woff|woff2|ico|txt|webmanifest|map|gif|avif|ttf|otf)$') {
  throw "Unexpected web asset type: $Name"
 }
}

# Regression checks for the updater's path and extension restrictions.
foreach ($bad in @('js\dashboard-app.js','../index.html','js/../index.html','/index.html','js/CON.js','js/bad./x.js','payload.exe','js/a b.js')) {
 $rejected = $false
 try { Assert-WebEntry $bad } catch { $rejected = $true }
 if (!$rejected) { throw "Unsafe entry accepted: $bad" }
}
Assert-WebEntry 'js/dashboard-app.js'
Assert-WebEntry 'web-manifest.json'

if ($Version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$' -or $Version.Length -gt 30) { throw 'Invalid web version' }
$root = (Resolve-Path -LiteralPath $Source).Path.TrimEnd([char[]]@('\','/'))
$destinationPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
$required = @('index.html','change-schedule.html','status-colors.html','change-aliases.html','assets/compat.js','assets/compiled-expressions.js','css/tailwind-generated.css','js/vanilla-runtime.js','js/dashboard-app.js','web-manifest.json')
$files = @(Get-ChildItem -LiteralPath $root -Recurse -Force -File | Sort-Object FullName)
$expected = @{}
$total = 0L
foreach ($file in $files) {
 if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse point in package' }
 $name = $file.FullName.Substring($root.Length+1).Replace('\','/')
 Assert-WebEntry $name
 if ($expected.ContainsKey($name)) { throw "Duplicate ZIP entry: $name" }
 $expected[$name] = $file
 $total += $file.Length
 if ($total -gt 150000000 -or $expected.Count -gt 5000) { throw 'ZIP expansion limit' }
}
foreach ($name in $required) {
 if (!$expected.ContainsKey($name) -or $expected[$name].Length -le 0) { throw "Missing or empty required asset: $name" }
}
if (Test-Path -LiteralPath $destinationPath) { Remove-Item -LiteralPath $destinationPath -Force }
$archive = [IO.Compression.ZipFile]::Open($destinationPath,[IO.Compression.ZipArchiveMode]::Create)
try {
 foreach ($file in $files) {
  $name = $file.FullName.Substring($root.Length+1).Replace('\','/')
  [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,$file.FullName,$name,[IO.Compression.CompressionLevel]::Optimal)
 }
} finally { $archive.Dispose() }

# Validate actual ZIP entry names, not extracted paths (Windows extraction
# alone may accept backslashes which deployed Core rejects).
$size = (Get-Item -LiteralPath $destinationPath).Length
if ($size -le 0 -or $size -gt 50000000) { throw 'Invalid web ZIP size' }
$archive = [IO.Compression.ZipFile]::OpenRead($destinationPath)
try {
 $seen = @{}
 $total = 0L
 foreach ($entry in $archive.Entries) {
  $name = $entry.FullName
  Assert-WebEntry $name
  if ($seen.ContainsKey($name)) { throw "Duplicate ZIP entry: $name" }
  $seen[$name] = $true
  $total += $entry.Length
  if ($total -gt 150000000 -or $seen.Count -gt 5000) { throw 'ZIP expansion limit' }
  if (!$expected.ContainsKey($name) -or $entry.Length -ne $expected[$name].Length) { throw "ZIP entry mismatch: $name" }
 }
 if ($seen.Count -ne $expected.Count) { throw 'ZIP entry count mismatch' }
} finally { $archive.Dispose() }

# Exercise the same Windows extraction API used by Core on a fresh directory.
$target = Join-Path ([IO.Path]::GetTempPath()) ('mics-web-verify-'+[Guid]::NewGuid().ToString('N'))
try {
 Expand-Archive -LiteralPath $destinationPath -DestinationPath $target -ErrorAction Stop
 $manifest = Get-Content -LiteralPath (Join-Path $target 'web-manifest.json') -Raw | ConvertFrom-Json
 if ($manifest.web_version -ne $Version -or $manifest.api_version -ne 1 -or $manifest.min_core -ne '0.2.69') { throw 'Web manifest incompatible' }
 foreach ($name in $expected.Keys) {
  $actual = Join-Path $target $name
  if (!(Test-Path -LiteralPath $actual -PathType Leaf)) { throw "Missing extracted asset: $name" }
  if ((Get-FileHash -LiteralPath $actual -Algorithm SHA256).Hash -ne (Get-FileHash -LiteralPath $expected[$name].FullName -Algorithm SHA256).Hash) { throw "Extracted asset hash mismatch: $name" }
 }
 Write-Output "WEB_ZIP_UPDATER_COMPATIBLE $Version entries=$($seen.Count) size=$size"
 Write-Output "WEB_PACKAGE_VALIDATED $Version"
 Write-Output "WEB_ZIP_SHA256 $((Get-FileHash -LiteralPath $destinationPath -Algorithm SHA256).Hash.ToLowerInvariant())"
} finally {
 if (Test-Path -LiteralPath $target) { Remove-Item -LiteralPath $target -Recurse -Force }
}
