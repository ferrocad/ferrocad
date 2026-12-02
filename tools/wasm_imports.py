#!/usr/bin/env python3
"""Assert a wasm module's import surface and required exports.

The freestanding OCCT kernel must have **zero** host imports: the link-time stubs
in ``ferrocad_wasm`` resolve every ``wasi_snapshot_preview1.*`` symbol inside the
module. That claim is the whole basis of the no-WASI-polyfill web host and of the
Wasmtime linker, so it belongs in CI, not in a comment.

This reads the binary directly (sections 2 and 7) so it needs no ``wasm-tools``,
``wasm-objdump``, or Node — the cross image has none of those.

Usage::

    python3 tools/wasm_imports.py FILE.wasm              # print imports/exports
    python3 tools/wasm_imports.py --check FILE.wasm      # fail on any import
    python3 tools/wasm_imports.py --check \
        --require-export spike_run FILE.wasm             # and require exports

``--allow-import module.field`` permits one documented import; the default
allowlist is empty, which is the current kernel contract. A new OCCT entry point
that pulls in a WASI symbol fails here until ``ferrocad_wasm`` stubs it.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

MAGIC = b"\0asm\x01\0\0\0"

# Section ids this tool reads.
IMPORT_SECTION = 2
EXPORT_SECTION = 7


class WasmError(ValueError):
    """The input is not a well-formed wasm module this tool can read."""


def _uleb(data: bytes, i: int) -> tuple[int, int]:
    result = 0
    shift = 0
    while True:
        if i >= len(data):
            raise WasmError("truncated LEB128")
        byte = data[i]
        i += 1
        result |= (byte & 0x7F) << shift
        if not byte & 0x80:
            return result, i
        shift += 7
        if shift > 63:
            raise WasmError("LEB128 is too long")


def _name(data: bytes, i: int) -> tuple[str, int]:
    length, i = _uleb(data, i)
    end = i + length
    if end > len(data):
        raise WasmError("truncated name")
    return data[i:end].decode("utf-8"), end


def _skip_limits(data: bytes, i: int) -> int:
    flags, i = _uleb(data, i)
    _, i = _uleb(data, i)  # minimum
    if flags & 1:
        _, i = _uleb(data, i)  # maximum
    return i


def _skip_import_desc(data: bytes, i: int, kind: int) -> int:
    if kind == 0:  # func: typeidx
        _, i = _uleb(data, i)
    elif kind == 1:  # table: reftype, limits
        i += 1
        i = _skip_limits(data, i)
    elif kind == 2:  # memory: limits
        i = _skip_limits(data, i)
    elif kind == 3:  # global: valtype, mut
        i += 2
    elif kind == 4:  # tag: attribute, typeidx
        i += 1
        _, i = _uleb(data, i)
    else:
        raise WasmError(f"unknown import kind {kind}")
    return i


def parse(data: bytes) -> tuple[list[tuple[str, str]], list[str]]:
    """Return ``([(module, field)], [export_name])`` for ``data``."""
    if not data.startswith(MAGIC):
        raise WasmError("not a wasm module (bad magic or version)")

    imports: list[tuple[str, str]] = []
    exports: list[str] = []
    i = len(MAGIC)

    while i < len(data):
        section_id = data[i]
        i += 1
        size, i = _uleb(data, i)
        end = i + size
        if end > len(data):
            raise WasmError("truncated section")
        payload = data[i:end]

        if section_id == IMPORT_SECTION:
            j = 0
            count, j = _uleb(payload, j)
            for _ in range(count):
                module, j = _name(payload, j)
                field, j = _name(payload, j)
                if j >= len(payload):
                    raise WasmError("truncated import")
                kind = payload[j]
                j += 1
                j = _skip_import_desc(payload, j, kind)
                imports.append((module, field))
        elif section_id == EXPORT_SECTION:
            j = 0
            count, j = _uleb(payload, j)
            for _ in range(count):
                name, j = _name(payload, j)
                if j >= len(payload):
                    raise WasmError("truncated export")
                j += 1  # kind
                _, j = _uleb(payload, j)  # index
                exports.append(name)

        i = end

    return imports, exports


def check(
    imports: list[tuple[str, str]],
    exports: list[str],
    allowed: set[tuple[str, str]],
    required: list[str],
) -> list[str]:
    """Return human-readable problems; empty means the module passed."""
    problems: list[str] = []
    for module, field in imports:
        if (module, field) not in allowed:
            problems.append(
                f"undocumented import {module}.{field}"
                " (stub it in ferrocad_wasm or add --allow-import)"
            )
    for name in required:
        if name not in exports:
            problems.append(f"missing required export {name} (build with --features spike?)")
    return problems


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("module", type=Path, help="the .wasm file to inspect")
    parser.add_argument(
        "--check",
        action="store_true",
        help="exit 1 on an import outside the allowlist or a missing required export",
    )
    parser.add_argument(
        "--allow-import",
        action="append",
        default=[],
        metavar="MODULE.FIELD",
        help="permit one documented import; repeatable (default: none)",
    )
    parser.add_argument(
        "--require-export",
        action="append",
        default=[],
        metavar="NAME",
        help="require an export; repeatable",
    )
    args = parser.parse_args(argv)

    allowed: set[tuple[str, str]] = set()
    for entry in args.allow_import:
        module, _, field = entry.partition(".")
        if not module or not field:
            parser.error(f"--allow-import wants module.field, got {entry!r}")
        allowed.add((module, field))

    try:
        imports, exports = parse(args.module.read_bytes())
    except (OSError, WasmError) as error:
        print(f"wasm imports: {args.module}: {error}", file=sys.stderr)
        return 2

    if not args.check:
        print(f"{args.module}: {len(imports)} import(s), {len(exports)} export(s)")
        for module, field in imports:
            print(f"  import {module}.{field}")
        for name in exports:
            print(f"  export {name}")
        return 0

    problems = check(imports, exports, allowed, args.require_export)
    if problems:
        print(f"wasm imports: FAIL {args.module}", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1

    print(
        f"wasm imports: ok — {args.module.name} has {len(imports)} import(s) "
        f"and {len(exports)} export(s)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
