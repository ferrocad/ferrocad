#!/usr/bin/env sh
# Headless check for the browser WIT geometry lane (`www/kernel-wit/`).
#
#   crates/ferrocad_web_gpui/kernel-wit-harness.sh
#   PORT=8137 CHROME=/path/to/chrome crates/ferrocad_web_gpui/kernel-wit-harness.sh
#
# Serves the already-transpiled `www/kernel-wit/generated/` component (Brotli-
# compressed when `.wasm.br` is present, via `kernel-wit-serve.py`) and loads
# `harness.html` in headless Chrome through `kernel-wit-harness.mjs` (DevTools
# protocol, so it waits for the async worker round-trips rather than dumping the
# DOM on an early virtual-time tick). The harness asserts box bounds, mass
# properties, a 12-triangle mesh, a BRep round trip, fillet/fuse/cut, a placement,
# and the retire-and-respawn handle rule, then writes `window.__ferrocadKernel`.
#
# Build the input first with:
#   sh crates/ferrocad_occt_wasm_host_wit/build-geometry.sh
#   npx -y @bytecodealliance/jco transpile target/ferrocad_geometry.component.wasm \
#     -o crates/ferrocad_web_gpui/www/kernel-wit/generated --name ferrocad_geometry \
#     --bindgen-enable-wasm-exnref
#
# Without Chrome, or without the transpiled bundle, it prints `skipped: …` and
# exits 0 so it never blocks a developer who has not built the lane.
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR/../.."

PORT="${PORT:-8137}"
WWW="crates/ferrocad_web_gpui/www"
GENERATED="$WWW/kernel-wit/generated"
BASE="http://127.0.0.1:$PORT"
SERVER_PID=
TMP=

cleanup() {
    if [ -n "$SERVER_PID" ]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    if [ -n "$TMP" ]; then
        rm -rf "$TMP"
    fi
}
trap cleanup EXIT

find_chrome() {
    if [ -n "${CHROME:-}" ]; then
        [ -x "$CHROME" ] || return 1
        printf '%s\n' "$CHROME"
        return 0
    fi
    for name in google-chrome google-chrome-stable chromium chromium-browser; do
        if command -v "$name" >/dev/null 2>&1; then
            command -v "$name"
            return 0
        fi
    done
    return 1
}

if [ ! -f "$GENERATED/ferrocad_geometry.js" ] || [ ! -f "$GENERATED/ferrocad_geometry.core.wasm" ]; then
    echo "skipped: no transpiled component in $GENERATED (run the jco command in the header)" >&2
    exit 0
fi

CHROME=$(find_chrome) || {
    echo "skipped: no Chrome found (set CHROME=/path/to/chrome)" >&2
    exit 0
}

TMP=$(mktemp -d)
# The lane's server sends the precompressed core wasm with `Content-Encoding: br`;
# `http.server` would send it raw.
python3 "$SCRIPT_DIR/kernel-wit-serve.py" --directory "$WWW" --port "$PORT" \
    >"$TMP/server.log" 2>&1 &
SERVER_PID=$!

tries=0
while [ "$tries" -lt 100 ]; do
    if python3 -c 'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 0.2).close()' "$PORT" 2>/dev/null; then
        break
    fi
    tries=$((tries + 1))
    sleep 0.1
done
if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "failed to start the static server on port $PORT" >&2
    cat "$TMP/server.log" >&2
    exit 1
fi

echo "headless Chrome: $BASE/kernel-wit/harness.html"
status=0
node "$SCRIPT_DIR/kernel-wit-harness.mjs" "$BASE/kernel-wit/harness.html" "$CHROME" || status=$?
if grep -Fq 'serving brotli:' "$TMP/server.log"; then
    echo "transfer:"
    grep -F 'serving brotli:' "$TMP/server.log" | sed 's/^/  /'
else
    echo "note: the core wasm was served uncompressed (no .br; rerun transpile-kernel.sh)"
fi
exit "$status"
