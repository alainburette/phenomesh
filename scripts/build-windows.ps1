# Builds Phenomesh for 64-bit Windows and zips it with the licences.
# Run it in PowerShell on a Windows PC that has Rust (https://rustup.rs) and the Visual Studio C++
# build tools. Rustup fetches the Rust version named in rust-toolchain.toml by itself.
$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $repo "dist"
$target = "x86_64-pc-windows-msvc"
$versionLine = Select-String -Path (Join-Path $repo "Cargo.toml") -Pattern '^version = "(.*)"' |
    Select-Object -First 1
$version = $versionLine.Matches[0].Groups[1].Value
$name = "Phenomesh-windows-x86_64"
$stage = Join-Path $dist $name
$zip = Join-Path $dist "$name.zip"
Write-Host ">> Phenomesh $version (Windows x86_64)"

Write-Host ">> cargo build --release --target $target"
Push-Location $repo
try {
    cargo build --release --locked --bin phenomesh --target $target
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}
finally {
    Pop-Location
}

if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item (Join-Path $repo "target/$target/release/phenomesh.exe") (Join-Path $stage "Phenomesh.exe")
Copy-Item (Join-Path $repo "LICENSE") (Join-Path $stage "LICENSE.txt")
Copy-Item (Join-Path $repo "THIRD-PARTY-LICENSES.html") $stage

Write-Host ">> zip -> $zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip
Remove-Item -Recurse -Force $stage
$hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
Set-Content -Path "$zip.sha256" -Value "$hash  $name.zip" -Encoding ascii
Write-Host ">> done: $zip"
Write-Host ">> not signed: Windows warns on the first start. Click More info, then Run anyway."
