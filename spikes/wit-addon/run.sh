#!/usr/bin/env sh
# Build the two pilot components and run the imported one through Wasmtime.
#
#   sh run.sh
#
# Requires: rustup with wasm32-unknown-unknown, wasm-tools, and network for the
# first cargo build (wit-bindgen + wasmtime).
set -eu
cd "$(dirname "$0")"

if ! command -v wasm-tools >/dev/null 2>&1; then
    echo "wasm-tools is required: cargo install wasm-tools --locked" >&2
    exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
    echo "python3 is required for inspect_wat.py" >&2
    exit 1
fi

rustup target add wasm32-unknown-unknown >/dev/null
mkdir -p out

echo "== building the addon-shaped guest (imports document.call)"
(
    cd guest
    CARGO_TARGET_DIR=../target-import \
        cargo build --release --target wasm32-unknown-unknown
)
wasm-tools component new \
    target-import/wasm32-unknown-unknown/release/ferrocad_wit_addon_pilot.wasm \
    -o out/addon-import.component.wasm

echo "== building the kernel-shaped guest (export-only)"
(
    cd guest
    CARGO_TARGET_DIR=../target-export \
        cargo build --release --target wasm32-unknown-unknown --no-default-features
)
wasm-tools component new \
    target-export/wasm32-unknown-unknown/release/ferrocad_wit_addon_pilot.wasm \
    -o out/addon-export.component.wasm

echo "== building the representative export-only guest (resource + list/string)"
(
    cd guest-resource
    CARGO_TARGET_DIR=../target-resource \
        cargo build --release --target wasm32-unknown-unknown
)
wasm-tools component new \
    target-resource/wasm32-unknown-unknown/release/ferrocad_wit_addon_resource_pilot.wasm \
    -o out/addon-export-resource.component.wasm

echo "== inspecting the nested core modules"
sh inspect.sh

echo "== running the imported component"
(
    cd host
    cargo run --release -- ../out/addon-import.component.wasm
)
