#!/usr/bin/env sh
# Build the WIT addon pilot guest and componentize it.
#
#   sh crates/ferrocad_addon_component/build.sh
#
# Requires `wasm32-unknown-unknown` and `wasm-tools`. The output is
# `target/ferrocad_addon_component.component.wasm`; the host lifecycle test
# reads it through `FERROCAD_COMPONENT_WASM`.
set -eu

cd "$(dirname "$0")/../.."

cargo build -p ferrocad_addon_component --target wasm32-unknown-unknown --release \
    --features component-model
wasm-tools component new \
    target/wasm32-unknown-unknown/release/ferrocad_addon_component.wasm \
    -o target/ferrocad_addon_component.component.wasm

echo "built target/ferrocad_addon_component.component.wasm"
