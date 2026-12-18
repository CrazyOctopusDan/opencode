# Complete the cross-compiled CLI archives on the Windows toolchain host.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'Visual Studio C++ toolchain not found' }
$archives = (Resolve-Path dist/archives).Path
$hashes = Get-Content "$archives/SHA256SUMS"
foreach ($target in 'windows-x64-baseline', 'windows-x64', 'windows-arm64') {
    $arch = $target.Split('-')[1]
    $zip = "opencode-$target.zip"
    $expected = $hashes | Where-Object { $_.EndsWith("  $zip") }
    if (!$expected -or (Get-FileHash "$archives/$zip").Hash -ne $expected.Substring(0,64)) { throw "Bad digest for $zip" }
    $folder = Join-Path $env:RUNNER_TEMP $target
    Expand-Archive -LiteralPath "$archives/$zip" -DestinationPath $folder
    $dll = Get-ChildItem "$vs/VC/Redist/MSVC/*/$arch/Microsoft.VC*.CRT/vcruntime140.dll" |
        Sort-Object { [version]$_.VersionInfo.FileVersionRaw } -Descending | Select-Object -First 1
    if (!$dll) { throw "Missing VC redistributable for $arch" }
    $signature = Get-AuthenticodeSignature -LiteralPath $dll.FullName
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation,') {
        throw "Untrusted redistributable for $arch"
    }
    Copy-Item -LiteralPath $dll.FullName -Destination "$folder/vcruntime140.dll"
    New-Item -ItemType Directory -Path "$folder/data" | Out-Null
    Copy-Item travelsky/pack/windows.txt "$folder/data/README.txt"
    Set-Content -LiteralPath "$folder/opencode-portable" -Value '1' -Encoding ascii
    python travelsky/pack/verify.py $target $folder
    Compress-Archive -Path "$folder/*" -DestinationPath "$archives/$zip" -Force
}
Get-FileHash "$archives/*.zip" | ForEach-Object { $_.Hash.ToLowerInvariant() + '  ' + [IO.Path]::GetFileName($_.Path) } |
    Set-Content -Encoding ascii "$archives/SHA256SUMS"
