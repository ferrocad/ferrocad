#!/usr/bin/env sh
# Transpile the WIT geometry component for the browser lane with jco.
#
#   crates/ferrocad_web_gpui/transpile-kernel.sh
#   COMPONENT=target/other.component.wasm OUT=/tmp/kernel crates/ferrocad_web_gpui/transpile-kernel.sh
#
# The input is the component `build-geometry.sh` produces. The output is the
# `generated/` tree the worker imports; it is ignored by git (the core wasm is
# ~30 MB), so this is the only supported way to make it.
#
# `--bindgen-enable-wasm-exnref` is required: the OCCT core module is built with
# `-fwasm-exceptions`/exnref, and without the flag jco refuses it with
# "exception refs not supported without the exception handling feature".
# Requires network for `npx` the first time (it caches the CLI).
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR/../.."

COMPONENT="${COMPONENT:-target/ferrocad_geometry.component.wasm}"
OUT="${OUT:-crates/ferrocad_web_gpui/www/kernel-wit/generated}"

if [ ! -f "$COMPONENT" ]; then
    echo "missing $COMPONENT" >&2
    echo "build it first: sh crates/ferrocad_occt_wasm_host_wit/build-geometry.sh" >&2
    exit 1
fi

mkdir -p "$OUT"
echo "jco transpile $COMPONENT -> $OUT"
npx -y @bytecodealliance/jco transpile "$COMPONENT" \
    -o "$OUT" \
    --name ferrocad_geometry \
    --bindgen-enable-wasm-exnref
echo "done: $OUT/ferrocad_geometry.js + ferrocad_geometry.core.wasm"
