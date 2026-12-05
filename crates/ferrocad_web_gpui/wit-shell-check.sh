#!/usr/bin/env sh
# Serve the built www/ and check that the shell boots on the WIT kernel.
#
#   crates/ferrocad_web_gpui/wit-shell-check.sh
#   PORT=8161 CHROME=/path/to/chrome crates/ferrocad_web_gpui/wit-shell-check.sh
#
# Needs `run.sh --build-only` and `transpile-kernel.sh` to have run; without the
# built shell or a browser it prints `skipped: …` and exits 0.
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR/../.."

PORT="${PORT:-8161}"
WWW="crates/ferrocad_web_gpui/www"
BASE="http://127.0.0.1:$PORT"
SERVER_PID=
TMP=

cleanup() {
    if [ -n "$SERVER_PID" ]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    [ -n "$TMP" ] && rm -rf "$TMP"
}
trap cleanup EXIT

find_chrome() {
    if [ -n "${CHROME:-}" ]; then
        [ -x "$CHROME" ] && { printf '%s\n' "$CHROME"; return 0; }
        return 1
    fi
    for name in google-chrome google-chrome-stable chromium chromium-browser; do
        if command -v "$name" >/dev/null 2>&1; then
            command -v "$name"
            return 0
        fi
    done
    return 1
}

if [ ! -f "$WWW/pkg/ferrocad_web_gpui.js" ]; then
    echo "skipped: no built shell in $WWW/pkg (run run.sh --build-only)" >&2
    exit 0
fi
if [ ! -f "$WWW/kernel-wit/generated/ferrocad_geometry.js" ]; then
    echo "skipped: no transpiled WIT kernel (run transpile-kernel.sh)" >&2
    exit 0
fi
CHROME=$(find_chrome) || {
    echo "skipped: no Chrome found (set CHROME=/path/to/chrome)" >&2
    exit 0
}

TMP=$(mktemp -d)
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

echo "headless Chrome: $BASE/"
status=0
node "$SCRIPT_DIR/wit-shell-check.mjs" "$BASE/" "$CHROME" || status=$?
if grep -Fq 'serving brotli:' "$TMP/server.log"; then
    echo "transfer:"
    grep -F 'serving brotli:' "$TMP/server.log" | sed 's/^/  /'
fi
exit "$status"
