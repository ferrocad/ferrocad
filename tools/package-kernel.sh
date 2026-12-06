#!/usr/bin/env sh
# Build, optimize, compress and manifest the linked OCCT wasm kernel.
#
# Usage: tools/package-kernel.sh [output-dir]
#
# The caller must source `tools/wasm-prepare.sh` and run
# `prepare_wasm_toolchain` / `prepare_wasm_kernel` first. `wasm-opt` is optional
# (the unoptimized module is still valid); `brotli` is required for the raw
# module's `.br` asset.
#
# Also builds the product geometry WIT component
# (`ferrocad_geometry.component.wasm`) beside the raw pair, with a `.br` when
# Brotli is available. The desktop editions and the browser host load the
# component by default. `wasm-tools` is optional: without it the component is
# skipped with a warning and the raw kernel still ships.
set -eu

: "${OCCT_WASM_ROOT:?source tools/wasm-prepare.sh and run prepare_wasm_kernel first}"
KERNEL=${KERNEL:-$OCCT_WASM_ROOT}
OCCT_RELEASE=${OCCT_RELEASE:-unknown}

OUT=${1:-target/kernel}
WASM=target/wasm32-unknown-unknown/release/ferrocad_occt_wasm.wasm
WASM_OPT=${WASM_OPT:-wasm-opt}
BROTLI=${BROTLI:-brotli}

cargo build --release -p ferrocad_occt_wasm --target wasm32-unknown-unknown --locked

mkdir -p "$OUT"
cp "$WASM" "$OUT/ferrocad_occt_wasm.wasm"

if command -v "$WASM_OPT" >/dev/null 2>&1; then
  if ! "$WASM_OPT" -Oz --strip-debug -o "$OUT/ferrocad_occt_wasm.wasm" "$WASM"; then
    echo "wasm-opt failed; shipping the unoptimized module" >&2
    cp "$WASM" "$OUT/ferrocad_occt_wasm.wasm"
  fi
else
  echo "wasm-opt not found; shipping the unoptimized module" >&2
fi

if command -v "$BROTLI" >/dev/null 2>&1; then
  "$BROTLI" -q 11 -f -o "$OUT/ferrocad_occt_wasm.wasm.br" "$OUT/ferrocad_occt_wasm.wasm"
elif python3 -c 'import brotli' >/dev/null 2>&1; then
  python3 -c 'import brotli, sys; open(sys.argv[2], "wb").write(brotli.compress(open(sys.argv[1], "rb").read(), quality=11))' \
    "$OUT/ferrocad_occt_wasm.wasm" "$OUT/ferrocad_occt_wasm.wasm.br"
else
  echo "brotli not found; install it, set BROTLI, or install the python brotli module" >&2
  exit 1
fi

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}
size_of() { wc -c < "$1" | tr -d ' '; }

PREFIX_MANIFEST="$KERNEL/manifest.json"
WASM_SHA=$(sha256_of "$OUT/ferrocad_occt_wasm.wasm")
BR_SHA=$(sha256_of "$OUT/ferrocad_occt_wasm.wasm.br")
WASM_SIZE=$(size_of "$OUT/ferrocad_occt_wasm.wasm")
BR_SIZE=$(size_of "$OUT/ferrocad_occt_wasm.wasm.br")
PREFIX_SHA=$(sha256_of "$PREFIX_MANIFEST")
OCCT_VERSION=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["occt_version"])' "$PREFIX_MANIFEST")
# Keep the manifest's ABI version in lockstep with the crate that defines it,
# rather than a hand-maintained literal that drifts on the next bump.
ABI_VERSION=$(python3 -c 'import re,sys; print(re.search(r"ABI_VERSION:\s*u8\s*=\s*(\d+)", open(sys.argv[1]).read()).group(1))' crates/ferrocad_occt_wasm_abi/src/lib.rs)

cat > "$OUT/manifest-kernel-wasm32-unknown-unknown.json" <<JSON
{
  "schema": 1,
  "kind": "wasm-kernel",
  "abi_version": $ABI_VERSION,
  "occt_version": "$OCCT_VERSION",
  "target": "wasm32-unknown-unknown",
  "wasm_eh": "exnref",
  "simd128": true,
  "occt_dist": {
    "release": "$OCCT_RELEASE",
    "manifest_sha256": "$PREFIX_SHA"
  },
  "artifacts": [
    { "name": "ferrocad_occt_wasm.wasm", "sha256": "$WASM_SHA", "size": $WASM_SIZE },
    { "name": "ferrocad_occt_wasm.wasm.br", "sha256": "$BR_SHA", "size": $BR_SIZE }
  ]
}
JSON

echo "kernel artifact: $OUT"
echo "  wasm: $WASM_SIZE bytes ($WASM_SHA)"
echo "  br:   $BR_SIZE bytes ($BR_SHA)"

# The product geometry component: the same crate built with `geometry-wit` and
# componentized with `wasm-tools`. The host reads it by filename from the same
# directory as the raw pair, so it needs no manifest entry and the raw manifest
# above is unchanged.
if command -v wasm-tools >/dev/null 2>&1; then
  # Same target dir as crates/ferrocad_occt_wasm_host_wit/build-geometry.sh, so
  # a browser build's cached wasm C++ objects are reused when they are present.
  COMPONENT_TARGET_DIR=${WIT_GUEST_TARGET_DIR:-target/wasm-cargo}
  # `--no-default-features` keeps the raw `alloc`/`invoke` transport (and
  # `ferrocad_occt_wasm_abi`) out of the product component.
  CARGO_TARGET_DIR="$COMPONENT_TARGET_DIR" \
    cargo build --release -p ferrocad_occt_wasm --target wasm32-unknown-unknown \
      --no-default-features --features geometry-wit --locked
  COMPONENT_CORE="$COMPONENT_TARGET_DIR/wasm32-unknown-unknown/release/ferrocad_occt_wasm.wasm"
  COMPONENT="$OUT/ferrocad_geometry.component.wasm"
  wasm-tools component new "$COMPONENT_CORE" -o "$COMPONENT"
  echo "  component: $(size_of "$COMPONENT") bytes"

  if command -v "$BROTLI" >/dev/null 2>&1; then
    "$BROTLI" -q 11 -f -o "$COMPONENT.br" "$COMPONENT"
  elif python3 -c 'import brotli' >/dev/null 2>&1; then
    python3 -c 'import brotli, sys; open(sys.argv[2], "wb").write(brotli.compress(open(sys.argv[1], "rb").read(), quality=11))' \
      "$COMPONENT" "$COMPONENT.br"
  else
    echo "brotli not found; shipping the component uncompressed" >&2
  fi
else
  echo "wasm-tools not found; skipping ferrocad_geometry.component.wasm (the raw kernel still ships)" >&2
fi
