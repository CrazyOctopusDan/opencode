#!/usr/bin/env bash
# Run at repository root after a frozen multi-platform install.
set -euo pipefail
case "${1:-}" in
  windows) targets=(windows-x64-baseline windows-x64 windows-arm64) ;;
  linux) targets=(linux-x64-baseline linux-x64 linux-arm64 linux-x64-musl linux-x64-baseline-musl linux-arm64-musl) ;;
  *) echo "Usage: bash travelsky/pack/cli.sh windows|linux" >&2; exit 2 ;;
esac
root=$PWD
version=$(node -p "require('./package.json').version")
bun_version=$(node -p "require('./package.json').packageManager.split('@')[1]")
test "$(bun --version)" = "$bun_version"
for pkg in core cli; do test "$version" = "$(node -p "require('./packages/$pkg/package.json').version")"; done
export OPENCODE_VERSION="$version" OPENCODE_CHANNEL=latest BUN_COMPILE_RELEASE="bun-v$bun_version"
mkdir -p dist/archives
for target in "${targets[@]}"; do
  output="$root/dist/build/$target"
  (cd packages/cli && OPENCODE_TARGET="$target" bun run build --skip-install --outdir="$output")
  pkg="$output/cli-$target"
  test "$(node -p "require('$pkg/package.json').version")" = "$version"
  archive="$root/dist/archives/opencode-$target"
  if [[ $target == windows-* ]]; then
    test -s "$pkg/bin/opencode.exe"
    python3 travelsky/pack/verify.py "$target" "$pkg/bin" --embedded --before-redist
    (cd "$pkg/bin" && zip -qr -FS "$archive.zip" .)
    unzip -tq "$archive.zip"
  else
    test -s "$pkg/bin/opencode"
    chmod +x "$pkg/bin/opencode"
    python3 travelsky/pack/verify.py "$target" "$pkg/bin" --embedded
    tar -czf "$archive.tar.gz" -C "$pkg/bin" .
    tar -tzf "$archive.tar.gz" | grep -Fx ./opencode
  fi
done
(cd dist/archives && sha256sum opencode-"$1"-* > SHA256SUMS)
