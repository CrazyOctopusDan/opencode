param([Parameter(Mandatory)][string]$Arch, [Parameter(Mandatory)][string]$Target)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = $PWD.Path
$work = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))).FullName
$out = (New-Item -ItemType Directory -Force -Path "$root/dist/desktop").FullName
$archive = "opencode-$Target.zip"
$expected = Get-Content "$root/dist/archives/SHA256SUMS" | Where-Object { $_.EndsWith("  $archive") }
if (!$expected -or (Get-FileHash "$root/dist/archives/$archive").Hash -ne $expected.Substring(0,64)) { throw 'CLI checksum mismatch' }
Expand-Archive -LiteralPath "$root/dist/archives/$archive" -DestinationPath "$work/cli"
$env:OPENCODE_RUNE_CLI_BIN = (Resolve-Path "$work/cli/opencode.exe").Path
if ($Arch -eq 'x64' -and (& $env:OPENCODE_RUNE_CLI_BIN --version).Trim() -ne "opencode v$env:OPENCODE_VERSION") { throw 'Wrong CLI version' }
if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS) { throw 'Use the Desktop workspace hybrid CRT flags' }
Push-Location packages/desktop
try {
    if ($Arch -eq 'arm64') { rustup target add aarch64-pc-windows-msvc }
    ./apps/installer/scripts/package.ps1 -Out "$work/build" -Arch $Arch -Profile release-thin -NoPgo
} finally {
    Pop-Location
}
$stem = "OpenCode-Rune-$env:OPENCODE_VERSION-windows-$Arch"
Copy-Item "$work/build/$stem-setup.exe" $out
# The installer must never contain the portable marker.
Expand-Archive -LiteralPath "$work/build/$stem.zip" -DestinationPath "$work/win-unpacked"
New-Item -ItemType Directory -Path "$work/win-unpacked/data" | Out-Null
Set-Content -LiteralPath "$work/win-unpacked/opencode-portable" -Value '1' -Encoding ascii
Copy-Item "$root/travelsky/pack/windows.txt" "$work/win-unpacked/data/README.txt"
Compress-Archive -LiteralPath "$work/win-unpacked" -DestinationPath "$out/$stem-unpacked.zip" -Force
Expand-Archive -LiteralPath "$out/$stem-unpacked.zip" -DestinationPath "$work/解压 verification"
$app = "$work/解压 verification/win-unpacked"
python travelsky/pack/verify.py $Target "$work/cli" --desktop $app
if ($Arch -eq 'x64') { python travelsky/pack/smoke.py $app "$work/cli" }
foreach ($name in "$stem-unpacked.zip", "$stem-setup.exe") {
    $hash = (Get-FileHash -LiteralPath "$out/$name").Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$out/$name.sha256" -Encoding ascii -Value "$hash  $name"
}
