#!/usr/bin/env sh
# Build the codec tests, the guest, and run the wasmi comparison.
set -eu
cd "$(dirname "$0")"

rustup target add wasm32-unknown-unknown >/dev/null

cargo test -p mesh_codec
cargo build --release -p ferrocad-binary-mesh-guest --target wasm32-unknown-unknown
cargo run --release -p ferrocad-binary-mesh-host -- \
    target/wasm32-unknown-unknown/release/ferrocad_binary_mesh_guest.wasm
