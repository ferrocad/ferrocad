#!/usr/bin/env sh
# Build the geometry component and check its import story.
#
#   sh crates/ferrocad_occt_wasm_host_wit/gate-geometry.sh
#
# The world is export-only: the component wrapper must have zero imports, and
# the inner $main may carry only the component-internal resource intrinsics.
set -eu
cd "$(dirname "$0")/../.."
python3 tools/gen_geometry_wit.py --check
sh crates/ferrocad_occt_wasm_host_wit/build-geometry.sh
python3 tools/wasm_imports.py --component-scope target/ferrocad_geometry.component.wasm
OUT=target/geometry-unbundled
rm -rf "$OUT"
mkdir -p "$OUT"
wasm-tools component unbundle --module-dir "$OUT" --threshold 0 \
    -o "$OUT/wrapper.wasm" target/ferrocad_geometry.component.wasm
python3 tools/wasm_imports.py --check --allow-component-internal \
    "$OUT/unbundled-module0.wasm"
