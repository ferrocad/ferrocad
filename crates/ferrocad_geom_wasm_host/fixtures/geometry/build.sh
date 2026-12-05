#!/usr/bin/env sh
# Build the fast geometry fixture component and check it in next to this script.
#
#   sh crates/ferrocad_geom_wasm_host/fixtures/geometry/build.sh
#
# No OCCT and no wasi toolchain: the guest is pure Rust. Needs
# wasm32-unknown-unknown and wasm-tools.
set -eu
cd "$(dirname "$0")"

(
    cd guest
    CARGO_TARGET_DIR=target \
        cargo build --release --target wasm32-unknown-unknown --offline
)
wasm-tools component new \
    guest/target/wasm32-unknown-unknown/release/ferrocad_geom_echo_guest.wasm \
    -o geometry.component.wasm
echo "built $(pwd)/geometry.component.wasm"
