#!/usr/bin/env sh
# Print the import section of every nested core module in the two components.
#
# This is the spike's actual measurement: an export-only guest should have an
# import-free inner core module if the canonical ABI's imports live only on the
# component wrapper. An addon-shaped guest will have the lowered document.call
# import somewhere; this tells us whether it is on the core module.
set -eu
cd "$(dirname "$0")"

for component in out/*.component.wasm; do
    [ -e "$component" ] || continue
    echo "== $component"
    wasm-tools print "$component" > "$component.wat"
    python3 inspect_wat.py "$component.wat"
done
