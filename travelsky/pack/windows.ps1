param(
    [Parameter(Mandatory)][string]$Arch,
    [Parameter(Mandatory)][string]$Target,
    [Parameter(Mandatory)][string]$Work,
    [Parameter(Mandatory)][ValidateSet('Build', 'Verify')][string]$Phase
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = $PWD.Path
$out = (New-Item -ItemType Directory -Force -Path "$root/dist/desktop").FullName
$stem = "OpenCode-Rune-$env:OPENCODE_VERSION-windows-$Arch"
if ($Phase -eq 'Build') {
    New-Item -ItemType Directory -Path $Work | Out-Null
    $archive = "opencode-$Target.zip"
    $expected = Get-Content "$root/dist/archives/SHA256SUMS" | Where-Object { $_.EndsWith("  $archive") }
    if (!$expected -or (Get-FileHash "$root/dist/archives/$archive").Hash -ne $expected.Substring(0,64)) { throw 'CLI checksum mismatch' }
    Expand-Archive -LiteralPath "$root/dist/archives/$archive" -DestinationPath "$Work/cli"
    $env:OPENCODE_RUNE_CLI_BIN = (Resolve-Path "$Work/cli/opencode.exe").Path
    if ($Arch -eq 'x64' -and (& $env:OPENCODE_RUNE_CLI_BIN --version).Trim() -ne "opencode v$env:OPENCODE_VERSION") { throw 'Wrong CLI version' }
    if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS) { throw 'Use the Desktop workspace hybrid CRT flags' }
    Push-Location packages/desktop
    try {
        if ($Arch -eq 'arm64') { rustup target add aarch64-pc-windows-msvc }
        ./apps/installer/scripts/package.ps1 -Out "$Work/build" -Arch $Arch -Profile release-thin -NoPgo
    } finally {
        Pop-Location
    }
    Copy-Item "$Work/build/$stem-setup.exe" $out
    # The installer must never contain the portable marker.
    Expand-Archive -LiteralPath "$Work/build/$stem.zip" -DestinationPath "$Work/win-unpacked"
    New-Item -ItemType Directory -Path "$Work/win-unpacked/data" | Out-Null
    Set-Content -LiteralPath "$Work/win-unpacked/opencode-portable" -Value '1' -Encoding ascii
    Copy-Item "$root/travelsky/pack/windows.txt" "$Work/win-unpacked/data/README.txt"
    Compress-Archive -LiteralPath "$Work/win-unpacked" -DestinationPath "$out/$stem-unpacked.zip" -Force
    return
}

Expand-Archive -LiteralPath "$out/$stem-unpacked.zip" -DestinationPath "$Work/解压 verification"
$app = "$Work/解压 verification/win-unpacked"
python travelsky/pack/verify.py $Target "$Work/cli" --desktop $app
if ($Arch -eq 'x64') { python travelsky/pack/smoke.py $app "$Work/cli" }
foreach ($name in "$stem-unpacked.zip", "$stem-setup.exe") {
    $hash = (Get-FileHash -LiteralPath "$out/$name").Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$out/$name.sha256" -Encoding ascii -Value "$hash  $name"
}
