#!/usr/bin/env sh
# Fetch the pinned Binaryen used to optimize the released kernel module.
#
# Prints the path to `wasm-opt`. Only the Linux x86_64 release is pinned; other
# hosts should set `WASM_OPT` to a local Binaryen 133+ instead.
set -eu
VERSION=133
SHA=2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489
OUT=${OUT:-target/tools/binaryen-$VERSION}
archive="target/tools/binaryen-$VERSION.tar.gz"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) asset="binaryen-version_$VERSION-x86_64-linux.tar.gz" ;;
  *)
    echo "no pinned Binaryen for $(uname -s)-$(uname -m); set WASM_OPT" >&2
    exit 1
    ;;
esac

if [ -x "$OUT/bin/wasm-opt" ]; then
  echo "$PWD/$OUT/bin/wasm-opt"
  exit 0
fi

mkdir -p target/tools
if [ ! -f "$archive" ]; then
  curl -sSL -o "$archive" \
    "https://github.com/WebAssembly/binaryen/releases/download/version_$VERSION/$asset"
fi
if command -v sha256sum >/dev/null 2>&1; then
  echo "$SHA  $archive" | sha256sum -c - >/dev/null
else
  echo "$SHA  $archive" | shasum -a 256 -c - >/dev/null
fi
rm -rf "$OUT"
mkdir -p "$OUT"
tar xzf "$archive" -C "$OUT" --strip-components=1
rm -f "$archive"
echo "$PWD/$OUT/bin/wasm-opt"
