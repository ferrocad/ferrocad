#!/usr/bin/env sh
# Grade condition 2 of the binary `stage_meshes` rule in headless Chrome.
#
#   spikes/binary-stage-meshes/grade.sh
#
# It expects the page to be built (`crates/ferrocad_web_gpui/run.sh --build-only`)
# and the spring bundle installed as `www/addons/toy.wasm` with its read-write
# manifest as `www/addons/toy.json`:
#
#   cp target/wasm-cargo/wasm32-unknown-unknown/release/ferrocad_addon_spring.wasm \
#      crates/ferrocad_web_gpui/www/addons/toy.wasm
#   cp mods/Spring/addon.json crates/ferrocad_web_gpui/www/addons/toy.json
#
# It prints one JSON line per run: the URL and the decode samples. Apply the two
# condition rule to the steady-state medians.
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WWW="$ROOT/crates/ferrocad_web_gpui/www"
PORT="${PORT:-8099}"
CDP_PORT="${CDP_PORT:-9223}"
PROFILE="$(mktemp -d)"
SERVER_PID=""
CHROME_PID=""

cleanup() {
    [ -z "$CHROME_PID" ] || kill "$CHROME_PID" 2>/dev/null || true
    [ -z "$SERVER_PID" ] || kill "$SERVER_PID" 2>/dev/null || true
    rm -rf "$PROFILE"
}
trap cleanup EXIT

python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$WWW" \
    >"$PROFILE/server.log" 2>&1 &
SERVER_PID=$!

tries=0
while [ "$tries" -lt 100 ]; do
    if python3 -c \
        'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 0.2).close()' \
        "$PORT" 2>/dev/null; then
        break
    fi
    tries=$((tries + 1))
    sleep 0.1
done

google-chrome --headless=new --no-sandbox --disable-dev-shm-usage \
    --use-angle=swiftshader --enable-unsafe-swiftshader \
    --remote-allow-origins='*' --window-size=1280,800 \
    --remote-debugging-port="$CDP_PORT" --user-data-dir="$PROFILE" \
    about:blank >"$PROFILE/chrome.log" 2>&1 &
CHROME_PID=$!

# Insert the spring, then tighten it several times, through the host's palette
# (`?keys=`). A direct `__ferrocadJs.runCommand` bypasses the shell's stage rebuild.
KEYS='ctrl-k;s;p;r;i;n;g;enter;wait:1200;ctrl-k;t;i;g;h;t;e;n;enter;wait:1200;ctrl-k;t;i;g;h;t;e;n;enter;wait:1200;ctrl-k;t;i;g;h;t;e;n;enter;wait:1200;ctrl-k;t;i;g;h;t;e;n;enter'

PAGE_URL="http://127.0.0.1:$PORT/?js=1&addons=wasm&stage-timing&keys=$KEYS" \
    EXPECT=6 CDP_PORT="$CDP_PORT" node "$ROOT/spikes/binary-stage-meshes/grade.mjs"
PAGE_URL="http://127.0.0.1:$PORT/?js=1&addons=wasm&stage-timing&force-json&keys=$KEYS" \
    EXPECT=6 CDP_PORT="$CDP_PORT" node "$ROOT/spikes/binary-stage-meshes/grade.mjs"
