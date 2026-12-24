#!/usr/bin/env bash
set -euo pipefail
arch=$1
target=$2
root=$PWD
stage=$3
phase=$4
stem="OpenCode-Rune-$OPENCODE_VERSION-linux-$arch"
if [[ "$phase" == build ]]; then
  mkdir "$stage"
  mkdir -p "$stage/cli" "$stage/raw" dist/desktop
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
  for ext in AppImage tar.zst deb rpm; do
    test -s "$stage/raw/$stem.$ext"
    cp "$stage/raw/$stem.$ext" "$root/dist/desktop/$stem.$ext"
  done
  exit 0
fi
if [[ "$phase" != verify ]]; then
  echo "Unknown packaging phase: $phase" >&2
  exit 2
fi
mkdir "$stage/app"
tar --zstd -xf "dist/desktop/$stem.tar.zst" -C "$stage/app"
python3 travelsky/pack/verify.py "$target" "$stage/cli" --desktop "$stage/app"
# Rune loads the X11 keyboard library at window creation. ELF imports and --version miss it.
rpm -qp --requires "dist/desktop/$stem.rpm" | grep -Fx 'libxkbcommon-x11.so.0()(64bit)'
dpkg-deb -f "dist/desktop/$stem.deb" Depends | grep -E '(^|, )libxkbcommon-x11-0(,|$)'
python3 -c 'import ctypes; ctypes.CDLL("libxkbcommon-x11.so.0")'
# Exercise the relative bin/share layout from another directory, without FUSE or installation.
xvfb-run -a bash -ec '
  xdpyinfo >/dev/null
  exec python3 travelsky/pack/smoke.py "$1"
' smoke "$stage/app"
(cd dist/desktop && sha256sum "$stem".* > SHA256SUMS)
