#!/usr/bin/env sh
# Build the WIT bench guest: the core module and its componentized form.
#
#   sh crates/ferrocad_occt_wasm_host_wit/build.sh
#
# Produces:
#   target/ferrocad_occt_wasm_wit.raw.wasm        (raw column)
#   target/ferrocad_occt_wasm_wit.core.wasm       (WIT core, pre-wrap)
#   target/ferrocad_occt_wasm_wit.component.wasm  (WIT column)
#
# Needs the wasm OCCT toolchain from `tools/wasm-prepare.sh` (wasi-sdk + the
# occt-dist prefix) and `wasm-tools`. A separate CARGO_HOME keeps the global
# `[env]` CC wrapper out of the wasm C++ bridge while keeping
# `rustc-wrapper = "kache"` and the shared registry/git caches.
set -eu

cd "$(dirname "$0")/../.."

. tools/wasm-prepare.sh
prepare_wasm_toolchain
prepare_wasm_kernel

# Use the normal cargo home so `rustc-wrapper = "kache"` stays active. The
# global `[env]` CC wrapper is inert for the wasi clang (cc-rs only recognises
# a wrapper already present in the compiler command), so the wasm C++ bridge
# builds without a temporary CARGO_HOME.
export OCCT_WASM_ROOT="$PWD/$KERNEL"
# Reuse the browser build's target dir so the cached wasm C++ objects are
# not recompiled. Override with WIT_GUEST_TARGET_DIR.
export CARGO_TARGET_DIR=${WIT_GUEST_TARGET_DIR:-target/wasm-cargo}

# The raw column: the shipped ABI with no WIT shims. The WIT guest's core
# module imports the component-internal `[resource-new]`/`[resource-drop]`
# intrinsics, so it cannot be instantiated as a plain core module; the raw
# column therefore loads this no-feature build of the same crate.
cargo build -p ferrocad_occt_wasm --release --target wasm32-unknown-unknown --locked
OUT="$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/ferrocad_occt_wasm.wasm"
cp "$OUT" target/ferrocad_occt_wasm_wit.raw.wasm

# The WIT column: the same crate with the bench world, componentized.
cargo build -p ferrocad_occt_wasm --release --target wasm32-unknown-unknown \
    --features guest-wit --locked
cp "$OUT" target/ferrocad_occt_wasm_wit.core.wasm
wasm-tools component new "$OUT" -o target/ferrocad_occt_wasm_wit.component.wasm

echo "built target/ferrocad_occt_wasm_wit.raw.wasm (raw), .core.wasm and .component.wasm (WIT)"
