#!/usr/bin/env sh
# Build the product geometry WIT guest and componentize it.
#
#   sh crates/ferrocad_occt_wasm_host_wit/build-geometry.sh
#
# Produces target/ferrocad_geometry.core.wasm and .component.wasm. Needs the
# wasm OCCT toolchain (tools/wasm-prepare.sh) and wasm-tools; reuses the cached
# wasm C++ objects in the browser build's target dir.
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
export CARGO_TARGET_DIR=${WIT_GUEST_TARGET_DIR:-target/wasm-cargo}
# `--no-default-features` keeps the raw `alloc`/`invoke` transport (and
# `ferrocad_occt_wasm_abi`) out of the product component; the WIT guest has its
# own arena and uses `ferrocad_geom::encode_tessellation`.
cargo build -p ferrocad_occt_wasm --release --target wasm32-unknown-unknown \
    --no-default-features --features geometry-wit --locked
CORE="$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/ferrocad_occt_wasm.wasm"
cp "$CORE" target/ferrocad_geometry.core.wasm
wasm-tools component new "$CORE" -o target/ferrocad_geometry.component.wasm
echo "built target/ferrocad_geometry.core.wasm and .component.wasm"
