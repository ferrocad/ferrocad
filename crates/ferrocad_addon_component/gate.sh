#!/usr/bin/env sh
# Build the pilot component and check the gate story on its inner $main module.
#
#   sh crates/ferrocad_addon_component/gate.sh
#
# Expected:
#  - the inner $main module passes with the component-internal resource
#    intrinsics and the versioned `document.call` allowlist;
#  - the wrapper is not zero-import (`--component-scope` is a kernel check);
#  - the $wit-component-fixup module's synthetic imports are not the $main
#    module and are not checked here.
set -eu

cd "$(dirname "$0")/../.."

sh crates/ferrocad_addon_component/build.sh

# `stage-meshes` is deliberately absent: assert the world, not only the imports.
# The check is substring-based and deliberately conservative — any occurrence of
# `stage-meshes` fails. It proves the *world* has no such export, not that no mesh
# payload exists anywhere (the `shape` resource has only `entity`); a future
# `mesh()` method on `shape` would need its own review, not this grep.
if wasm-tools component wit target/ferrocad_addon_component.component.wasm \
    | grep -q 'stage-meshes'; then
    echo "gate: stage-meshes must be absent from the pilot world" >&2
    exit 1
fi
echo "gate: stage-meshes is absent (the binary mesh body stays raw)"

OUT=target/addon-component-unbundled
rm -rf "$OUT"
mkdir -p "$OUT"
wasm-tools component unbundle --module-dir "$OUT" --threshold 0 \
    -o "$OUT/wrapper.wasm" target/ferrocad_addon_component.component.wasm

# `wasm-tools component unbundle` names the nested modules module0, module1, …;
# module0 is the `$main` core module for this component.
python3 tools/wasm_imports.py --check \
    --allow-component-internal \
    --allow-import 'ferrocad:addon-component/document@0.1.0.call' \
    "$OUT/unbundled-module0.wasm"
