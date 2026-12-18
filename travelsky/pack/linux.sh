#!/usr/bin/env bash
set -euo pipefail
arch=$1
target=$2
root=$PWD
stage=$(mktemp -d)
mkdir -p "$stage/cli" "$stage/app" "$stage/raw" dist/desktop
(cd dist/archives && sha256sum -c SHA256SUMS)
tar -xzf "dist/archives/opencode-$target.tar.gz" -C "$stage/cli"
export OPENCODE_RUNE_CLI_BIN="$stage/cli/opencode"
test -x "$OPENCODE_RUNE_CLI_BIN"
test "$("$OPENCODE_RUNE_CLI_BIN" --version)" = "opencode v$OPENCODE_VERSION"
(
  cd packages/desktop
  cargo build --locked --profile release-thin -p opencode-desktop
  OPENCODE_RUNE_MAX_GLIBC=2.31 OPENCODE_LINUX_REQUIRE_ZST=1 \
    bash apps/desktop/scripts/package-linux.sh target/release-thin/opencode-desktop "$stage/raw"
)
stem="OpenCode-Rune-$OPENCODE_VERSION-linux-$arch"
for ext in AppImage tar.zst deb rpm; do
  test -s "$stage/raw/$stem.$ext"
  cp "$stage/raw/$stem.$ext" "$root/dist/desktop/$stem.$ext"
done
tar --zstd -xf "dist/desktop/$stem.tar.zst" -C "$stage/app"
python3 travelsky/pack/verify.py "$target" "$stage/cli" --desktop "$stage/app"
# Exercise the relative bin/share layout from another directory, without FUSE or installation.
xvfb-run -a python3 travelsky/pack/smoke.py "$stage/app"
(cd dist/desktop && sha256sum "$stem".* > SHA256SUMS)
