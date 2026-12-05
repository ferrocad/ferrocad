#!/usr/bin/env python3
"""Print the import lines inside each nested `(core module ...)` of a WAT dump.

The component WAT is S-expression text. We do not need a full parser: scan for
`(core module`, match parentheses while skipping strings and WAT comments
(`;;` line comments and nested `(; ... ;)` block comments), then print any
`(import` line inside the block. This is a spike helper, not a wasm parser.
"""

from __future__ import annotations

import sys
from pathlib import Path


def _block_end(text: str, start: int) -> int:
    """The index just past the `)` matching the `(` at `start`."""
    depth = 0
    in_string = False
    escaped = False
    line_comment = False
    block_comment = 0
    position = start
    while position < len(text):
        char = text[position]
        nxt = text[position + 1] if position + 1 < len(text) else ""

        if line_comment:
            if char == "\n":
                line_comment = False
            position += 1
            continue

        if block_comment:
            if char == "(" and nxt == ";":
                block_comment += 1
                position += 2
                continue
            if char == ";" and nxt == ")":
                block_comment -= 1
                position += 2
                continue
            position += 1
            continue

        if in_string:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                in_string = False
            position += 1
            continue

        if char == ";" and nxt == ";":
            line_comment = True
            position += 2
            continue
        if char == "(" and nxt == ";":
            block_comment = 1
            position += 2
            continue
        if char == '"':
            in_string = True
        elif char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
            if depth == 0:
                return position + 1
        position += 1
    return len(text)


def core_modules(text: str) -> list[str]:
    blocks: list[str] = []
    start = 0
    while True:
        index = text.find("(core module", start)
        if index < 0:
            return blocks
        end = _block_end(text, index)
        blocks.append(text[index:end])
        start = end


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: inspect_wat.py FILE.wat", file=sys.stderr)
        return 2
    text = Path(sys.argv[1]).read_text()
    blocks = core_modules(text)
    if not blocks:
        print("  (no nested core module found)")
        return 0
    for number, block in enumerate(blocks):
        header = block.splitlines()[0].strip()
        imports = [
            line.strip()
            for line in block.splitlines()
            if line.strip().startswith("(import")
        ]
        print(f"  core module {number}: {header}")
        if imports:
            for line in imports:
                print(f"    import {line}")
        else:
            print("    (no imports)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
