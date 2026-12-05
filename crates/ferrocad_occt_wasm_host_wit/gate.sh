#!/usr/bin/env sh
# Build the bench artifacts and check the import story.
#
#   sh crates/ferrocad_occt_wasm_host_wit/gate.sh
#
# Expected:
#  - the pre-wrap core module is freestanding (no host-facing imports); it is
#    exactly what the raw column loads;
#  - the component wrapper has no component-scope imports (the kernel world is
#    export-only);
#  - the inner $main carries only the component-internal resource intrinsics;
#  - the world has no `stage-meshes` export (the mesh body stays raw).
set -eu

cd "$(dirname "$0")/../.."

sh crates/ferrocad_occt_wasm_host_wit/build.sh

RAW=target/ferrocad_occt_wasm_wit.raw.wasm
COMP=target/ferrocad_occt_wasm_wit.component.wasm

# 1. The raw column's module is import-free (the shipped ABI).
python3 tools/wasm_imports.py --check \
    --require-export alloc --require-export invoke --require-export occt_init "$RAW"

# 2. The component wrapper imports nothing.
python3 tools/wasm_imports.py --component-scope "$COMP"

# 3. The inner $main only carries the resource intrinsics.
OUT=target/kernel-wit-unbundled
rm -rf "$OUT"
mkdir -p "$OUT"
wasm-tools component unbundle --module-dir "$OUT" --threshold 0 \
    -o "$OUT/wrapper.wasm" "$COMP"
python3 tools/wasm_imports.py --check --allow-component-internal \
    "$OUT/unbundled-module0.wasm"

# 4. `stage-meshes` stays off the WIT boundary. The check is substring-based
#    and conservative: it proves the world has no such export, not that no mesh
#    payload exists anywhere (the bench world has no mesh-returning resource
#    method; a future one would need its own review).
if wasm-tools component wit "$COMP" | grep -q 'stage-meshes'; then
    echo "gate: stage-meshes must be absent from the bench world" >&2
    exit 1
fi
echo "gate: stage-meshes is absent (the mesh body stays on the raw boundary)"
