#!/usr/bin/env sh
# Fetch the pinned native OCCT prefix from FerroCAD's `occt-dist` release.
#
# Every native build (CI and local development) links this prefix instead of a
# distro or conda-forge package, so CI, the release artifacts and the wasm
# kernel all use one OCCT version (8.0.2). The wasm counterpart is
# `tools/wasm-prepare.sh`; keep the two pins in step with `occt-dist`'s
# `occt.lock`.
#
# The release manifest is fetched first and cross-checked (target, version and
# archive SHA-256) before the archive is accepted, so a swapped or truncated
# download fails closed.
#
# Usage:
#   sh tools/occt-prepare.sh [prefix]     # default .occt/prefix
#
# The workspace's `.cargo/config.toml` already points `OpenCASCADE_DIR`,
# `OCCT_INCLUDE_DIR` and the rpath at `.occt/prefix`, so a local build needs
# only this command. The Windows layout differs (`inc/`, `cmake/`,
# `win64/vc14/{bin,lib}`); the CI workflows export it explicitly.
set -eu

OCCT_RELEASE='v8.0.2-r4'
OCCT_VERSION='8.0.2'
OCCT_BASE_URL="https://github.com/ferrocad/occt-dist/releases/download/$OCCT_RELEASE"
PREFIX="${1:-.occt/prefix}"
MARKER="$PREFIX/.occt-dist"

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64)
    TRIPLE='x86_64-unknown-linux-gnu'
    HASH='c6e7dbf188d56124aeb7b46302c078ed1debcb8f71b853d6c7cd9e8fa98d94fa'
    ;;
  Darwin/arm64 | Darwin/aarch64)
    TRIPLE='aarch64-apple-darwin'
    HASH='8390302033ac63822d3856c2346b50384bc4a96b7d7c8225dca2f4eb49c664b3'
    ;;
  Darwin/x86_64)
    TRIPLE='x86_64-apple-darwin'
    HASH='e5fab3d166293bcdb68714d85c5c4cd529c2156fd89ffc48f5b6bfb1fde43753'
    ;;
  MINGW*/x86_64 | MSYS*/x86_64 | CYGWIN*/x86_64)
    TRIPLE='x86_64-pc-windows-msvc'
    HASH='14006f6e0c8c581eb15c61d9fb154e393bde31eb402f158ee2d7bb826c8d6449'
    ;;
  *)
    echo "occt-prepare: no occt-dist asset for $(uname -s)/$(uname -m)" >&2
    exit 1
    ;;
esac

ASSET="occt-$OCCT_VERSION-$TRIPLE-shared-abi1.tar.gz"
MANIFEST="manifest-native-$TRIPLE.json"

if [ -f "$MARKER" ] && [ "$(cat "$MARKER")" = "$OCCT_VERSION $TRIPLE $OCCT_RELEASE" ]; then
  echo "occt-prepare: $PREFIX already holds OCCT $OCCT_VERSION ($TRIPLE, $OCCT_RELEASE)"
  exit 0
fi

sha256_check() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c -
  else
    shasum -a 256 -c -
  fi
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "occt-prepare: fetching $OCCT_RELEASE $TRIPLE"
curl -sSL -f -o "$tmp/$MANIFEST" "$OCCT_BASE_URL/$MANIFEST"

grep -q "\"target\": \"$TRIPLE\"" "$tmp/$MANIFEST" || {
  echo "occt-prepare: manifest names the wrong target" >&2
  exit 1
}
grep -q "\"occt_version\": \"$OCCT_VERSION\"" "$tmp/$MANIFEST" || {
  echo "occt-prepare: manifest is not OCCT $OCCT_VERSION" >&2
  exit 1
}
grep -q "\"sha256\": \"$HASH\"" "$tmp/$MANIFEST" || {
  echo "occt-prepare: manifest does not record the pinned archive hash" >&2
  exit 1
}

curl -sSL -f -o "$tmp/$ASSET" "$OCCT_BASE_URL/$ASSET"
echo "$HASH  $tmp/$ASSET" | sha256_check >/dev/null || {
  echo "occt-prepare: $ASSET failed its SHA-256 check" >&2
  exit 1
}

mkdir -p "$PREFIX"
tar -xzf "$tmp/$ASSET" -C "$PREFIX"
printf '%s\n' "$OCCT_VERSION $TRIPLE $OCCT_RELEASE" > "$MARKER"
echo "occt-prepare: extracted OCCT $OCCT_VERSION into $PREFIX"
