#!/usr/bin/env sh
# Transpile the WIT geometry component for the browser lane with jco.
#
#   crates/ferrocad_web_gpui/transpile-kernel.sh
#   COMPONENT=target/other.component.wasm OUT=/tmp/kernel crates/ferrocad_web_gpui/transpile-kernel.sh
#   BROTLI_QUALITY=11 crates/ferrocad_web_gpui/transpile-kernel.sh
#
# The input is the component `build-geometry.sh` produces. The output is the
# `generated/` tree the worker imports; it is ignored by git (the core wasm is
# ~30 MB), so this is the only supported way to make it.
#
# `--bindgen-enable-wasm-exnref` is required: the OCCT core module is built with
# `-fwasm-exceptions`/exnref, and without the flag jco refuses it with
# "exception refs not supported without the exception handling feature".
# Requires network for `npx` the first time (it caches the CLI).
#
# The 30 MB core wasm is also written Brotli-compressed (`*.wasm.br`);
# `kernel-wit-serve.py` serves it with `Content-Encoding: br`. The default
# quality is 9 (~5 s, ~5.6 MiB here), which keeps local iteration fast; set
# BROTLI_QUALITY=10/11 for a smaller artifact (the release kernel uses 11 via
# `tools/package-kernel.sh`). If no Brotli tool is installed the raw file is
# served instead.
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR/../.."

COMPONENT="${COMPONENT:-target/ferrocad_geometry.component.wasm}"
OUT="${OUT:-crates/ferrocad_web_gpui/www/kernel-wit/generated}"
BROTLI_QUALITY="${BROTLI_QUALITY:-9}"

if [ ! -f "$COMPONENT" ]; then
    echo "missing $COMPONENT" >&2
    echo "build it first: sh crates/ferrocad_occt_wasm_host_wit/build-geometry.sh" >&2
    exit 1
fi

mkdir -p "$OUT"
echo "jco transpile $COMPONENT -> $OUT"
npx -y @bytecodealliance/jco transpile "$COMPONENT" \
    -o "$OUT" \
    --name ferrocad_geometry \
    --bindgen-enable-wasm-exnref

CORE="$OUT/ferrocad_geometry.core.wasm"
BR="$CORE.br"
compress_brotli() {
    if command -v "${BROTLI:-brotli}" >/dev/null 2>&1; then
        "${BROTLI:-brotli}" -q "$BROTLI_QUALITY" -f -o "$BR" "$CORE"
    elif python3 -c 'import brotli' >/dev/null 2>&1; then
        python3 -c 'import brotli, sys; open(sys.argv[2], "wb").write(brotli.compress(open(sys.argv[1], "rb").read(), quality=int(sys.argv[3])))' \
            "$CORE" "$BR" "$BROTLI_QUALITY"
    else
        echo "brotli not found; the core wasm will be served uncompressed" >&2
        return 0
    fi
}

if [ -f "$CORE" ]; then
    # Drop any stale compression first: if no tool is available, the server must
    # serve the new module raw, not a `.br` from an earlier core.
    rm -f "$BR"
    compress_brotli
    if [ -f "$BR" ]; then
        raw=$(wc -c < "$CORE")
        br=$(wc -c < "$BR")
        echo "brotli: $raw -> $br B (q$BROTLI_QUALITY)"
    fi
fi

echo "done: $OUT/ferrocad_geometry.js + ferrocad_geometry.core.wasm"
