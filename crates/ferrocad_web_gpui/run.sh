#!/usr/bin/env sh
# Build and serve the browser shell (the GPUI host). See README.md.
#
#   crates/ferrocad_web_gpui/run.sh
#   PORT=9000 crates/ferrocad_web_gpui/run.sh
#   JOBS=4 crates/ferrocad_web_gpui/run.sh
#   crates/ferrocad_web_gpui/run.sh --build-only
#   crates/ferrocad_web_gpui/run.sh --check        # build, headless smoke check, stop
#   WASM_OFFLINE=1 crates/ferrocad_web_gpui/run.sh   # build with no network
#
# This is the shell host: `ferrocad_shell_core`'s window with a real
# `ferrocad_core::Document` on the wasm OCCT kernel.
#
# The document tessellates through the kernel, so the build needs a wasm32
# C++ toolchain: `tools/wasm-prepare.sh` fetches wasi-sdk 33 (upstream, pinned by
# SHA-256), the `occt-dist` OCCT prefix and the wasm-bindgen CLI. Requirements:
# rustup with the wasm32-unknown-unknown target, curl, tar, git and python3.
# No container and no Docker.
#
# `CARGO_TARGET` is relative to the repository root. Point `CARGO_HOME` at a cargo
# home with the lock's crates to build without network (with `WASM_OFFLINE=1`).
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR/../.."
# shellcheck source=/dev/null
. tools/wasm-prepare.sh

PORT="${PORT:-8081}"
CARGO_TARGET="${CARGO_TARGET:-target/wasm-cargo}"
BUILD_ONLY=0
CHECK=0
NO_OPEN=0
# `CARGO_NET_OFFLINE` takes `true`/`false`, not `1`/`0`.
OFFLINE=false
[ -z "${WASM_OFFLINE:-}" ] || OFFLINE=true

usage() {
    # The header comment block is the usage text; drop the trailing `set -eu`.
    sed -n '2,/^set -eu$/p' "$0" | sed '$d'
}

for arg in "$@"; do
    case "$arg" in
        --build-only) BUILD_ONLY=1 ;;
        --check) CHECK=1 ;;
        --no-open) NO_OPEN=1 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown argument: $arg" >&2; usage >&2; exit 2 ;;
    esac
done

rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown || {
    echo "rustup target add wasm32-unknown-unknown" >&2
    exit 1
}

prepare_wasm_toolchain
prepare_wasm_kernel
prepare_wasm_bindgen

export OCCT_WASM_ROOT="$PWD/$KERNEL"
export CARGO_TARGET_DIR="$CARGO_TARGET"
export CARGO_NET_OFFLINE="$OFFLINE"

echo "building ferrocad_web_gpui for wasm32 ..."
cargo build --release -j "${JOBS:-2}" -p ferrocad_web_gpui -p ferrocad_addon_toy \
    --target wasm32-unknown-unknown --locked

# The wasm bundle the page fetches (`?addons=wasm`). A plain module with no
# wasm-bindgen glue: the loader provides its one import. Its manifest travels beside it:
# the desktop refuses writes without one, and a bundle copied from `www/addons/` must
# carry the capability it was written with.
cp "$CARGO_TARGET/wasm32-unknown-unknown/release/ferrocad_addon_toy.wasm" \
    crates/ferrocad_web_gpui/www/addons/toy.wasm
cp crates/ferrocad_addon_toy/addon.json crates/ferrocad_web_gpui/www/addons/toy.json

# Drop the debugging `name` section (8.8 MB of function names) and the
# `producers` section: they are download weight only, and a release build does not
# need them. The browser stack traces then fall back to function indices.
"$BINDGEN" --target web \
    --remove-name-section --remove-producers-section \
    --out-dir crates/ferrocad_web_gpui/www/pkg \
    "$CARGO_TARGET/wasm32-unknown-unknown/release/ferrocad_web_gpui.wasm"

# Precompress the shell wasm, as `transpile-kernel.sh` does for the WIT core.
# `loadWasm` fetches the `.wasm`; a host that negotiates `Accept-Encoding: br` (the
# local `kernel-wit-serve.py`, or a Brotli-capable CDN) answers with this `.br` and
# `Content-Encoding: br`, and the browser decodes it before `instantiateStreaming`.
# q9 is ~12 s on the 48 MB module; q11 is ~10 % smaller but takes ~2.5 min. The
# page's `loadWasm` fetches this `.br` explicitly and decodes it with the vendored
# `brotli-dec-wasm`, so GitHub Pages (which only gzips the `.wasm`) gets the Brotli
# size too; a host that serves the `.wasm` with `Content-Encoding: br` skips the
# decoder.
SHELL_WASM=crates/ferrocad_web_gpui/www/pkg/ferrocad_web_gpui_bg.wasm
SHELL_BR="$SHELL_WASM.br"
SHELL_QUALITY="${BROTLI_QUALITY:-9}"
SHELL_BROTLI="${BROTLI:-brotli}"
if command -v "$SHELL_BROTLI" >/dev/null 2>&1; then
    "$SHELL_BROTLI" -q "$SHELL_QUALITY" -f -o "$SHELL_BR" "$SHELL_WASM" \
        || echo "brotli failed; serving $SHELL_WASM uncompressed" >&2
elif python3 -c 'import brotli' >/dev/null 2>&1; then
    python3 -c 'import brotli, sys; open(sys.argv[2], "wb").write(brotli.compress(open(sys.argv[1], "rb").read(), quality=int(sys.argv[3])))' \
        "$SHELL_WASM" "$SHELL_BR" "$SHELL_QUALITY" \
        || echo "python brotli failed; serving $SHELL_WASM uncompressed" >&2
else
    echo "brotli not found; serving $SHELL_WASM uncompressed (install brotli)" >&2
fi
if [ -f "$SHELL_BR" ]; then
    echo "shell wasm: $(wc -c < "$SHELL_WASM") bytes -> $(wc -c < "$SHELL_BR") bytes (br q$SHELL_QUALITY)"
fi

# The mods the page fetches (B19). `www/mods/` is generated and ignored, and the page
# walks its index after the first frame, so a served tree without it is a page with no
# mods.
python3 tools/mods_pack.py

if [ "$BUILD_ONLY" = 1 ]; then
    echo "built crates/ferrocad_web_gpui/www/pkg"
    exit 0
fi

if [ "$CHECK" = 1 ]; then
    echo "built crates/ferrocad_web_gpui/www/pkg; running the headless smoke check"
    exec "$SCRIPT_DIR/smoke.sh"
fi

# wasm-bindgen's `--target web` output must be fetched over HTTP.
if [ "$NO_OPEN" = 0 ]; then
    (xdg-open "http://localhost:$PORT" >/dev/null 2>&1 \
        || open "http://localhost:$PORT" >/dev/null 2>&1 \
        || true) &
fi
echo "serving http://localhost:$PORT  (Ctrl-C to stop)"
cd crates/ferrocad_web_gpui/www
# The lane's server sends the precompressed WIT core wasm with
# `Content-Encoding: br`; `http.server` would send it raw.
exec python3 "$SCRIPT_DIR/kernel-wit-serve.py" --directory . --port "$PORT"
