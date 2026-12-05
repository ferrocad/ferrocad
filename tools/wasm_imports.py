#!/usr/bin/env python3
"""Assert a wasm module's import surface and required exports.

The freestanding OCCT kernel must have **no host-facing imports**: the link-time
stubs in ``ferrocad_wasm`` resolve every ``wasi_snapshot_preview1.*`` symbol
inside the module. That claim is the basis of the no-WASI-polyfill web host and
of the Wasmtime linker, so it belongs in CI, not in a comment.

A componentized kernel is not literally import-free on its inner core module: a
exported ``resource`` lowers to component-internal ``[export]…/[resource-new]*``
and ``[export]…/[resource-drop]*`` imports, satisfied by the component's own
exports, not by the host. ``--allow-component-internal`` permits that pattern
and still rejects every other import. The pattern is deliberate — module names
begin with ``[export]`` and field names begin with ``[resource-new]`` or
``[resource-drop]`` — so a wasm-tools version bump does not turn a kernel change
into a gate failure. Component scope must have no imports at all;
``--component-scope`` checks that on the wrapper.

This reads the binary directly (core sections 2 and 7, component import section
10) so it needs no ``wasm-tools``, ``wasm-objdump``, or Node — the cross image has
none of those.

Usage::

    python3 tools/wasm_imports.py FILE.wasm              # print imports/exports
    python3 tools/wasm_imports.py --check FILE.wasm      # fail on any import
    python3 tools/wasm_imports.py --check \
        --require-export spike_run FILE.wasm             # and require exports
    python3 tools/wasm_imports.py --check \
        --allow-component-internal FILE.wasm             # a resource-bearing kernel
    python3 tools/wasm_imports.py --component-scope component.wasm

``--allow-import module.field`` permits one documented host import; the default
allowlist is empty, which is the current kernel contract. A new OCCT entry point
that pulls in a WASI symbol fails here until ``ferrocad_wasm`` stubs it.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

MAGIC = b"\0asm\x01\0\0\0"

# A component binary has a different version word after the magic. The component
# import section is id 10; the inner core module is nested in a core-module
# section and is checked separately (the pre-wrap artifact).
COMPONENT_MAGIC = b"\0asm\x0d\0\x01\0"
COMPONENT_IMPORT_SECTION = 10

# Section ids this tool reads in a core module.
IMPORT_SECTION = 2
EXPORT_SECTION = 7

# The component-model resource intrinsics. wasm-tools spells the module name
# with an `[export]` prefix and the field with the intrinsic name; both are
# scaffolding, so match the shape, not one package's literal name/version.
COMPONENT_INTERNAL_MODULE_PREFIX = "[export]"
RESOURCE_INTRINSIC_PREFIXES = ("[resource-new]", "[resource-drop]")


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


def allow_entry(entry: str) -> tuple[str, str]:
    """Split a ``module.field`` allowlist entry on the **last** dot.

    A component import module can contain dots in its version
    (``ferrocad:addon-pilot/document@0.1.0``), so splitting on the first dot
    would truncate it. WIT field names do not contain dots, so the last dot is
    the separator.
    """
    module, _, field = entry.rpartition(".")
    if not module or not field:
        raise ValueError(f"wants module.field, got {entry!r}")
    return module, field


def is_component_internal_import(module: str, field: str) -> bool:
    """Whether an import is a component-internal resource intrinsic.

    The names are wasm-tools scaffolding: ``[export]<package>/<interface>`` for
    the module and ``[resource-new]<resource>`` / ``[resource-drop]<resource>``
    for the field. Match that shape, not a literal package/version.
    """
    return module.startswith(COMPONENT_INTERNAL_MODULE_PREFIX) and field.startswith(
        RESOURCE_INTRINSIC_PREFIXES
    )


def component_import_count(data: bytes) -> int:
    """The number of imports declared at component scope, or 0.

    Only the count is needed: the kernel wrapper must have none. The inner core
    module is checked separately (the pre-wrap core artifact), because a
    component binary nests it in a core-module section.
    """
    if not data.startswith(COMPONENT_MAGIC):
        raise WasmError("not a component (bad magic or version)")
    i = len(COMPONENT_MAGIC)
    while i < len(data):
        section_id = data[i]
        i += 1
        size, i = _uleb(data, i)
        end = i + size
        if end > len(data):
            raise WasmError("truncated component section")
        if section_id == COMPONENT_IMPORT_SECTION:
            payload = data[i:end]
            count, _ = _uleb(payload, 0)
            return count
        i = end
    return 0


def check(
    imports: list[tuple[str, str]],
    exports: list[str],
    allowed: set[tuple[str, str]],
    required: list[str],
    *,
    allow_component_internal: bool = False,
) -> list[str]:
    """Return human-readable problems; empty means the module passed.

    ``allow_component_internal`` permits the ``[export]…/[resource-new]*`` and
    ``[resource-drop]*`` intrinsics a resource-bearing component's inner core
    module carries; every other import is still a host-facing failure.
    """
    problems: list[str] = []
    for module, field in imports:
        if (module, field) in allowed:
            continue
        if allow_component_internal and is_component_internal_import(module, field):
            continue
        problems.append(
            f"undocumented host-facing import {module}.{field}"
            " (stub it in ferrocad_wasm, add --allow-import, or use"
            " --allow-component-internal for a resource intrinsic)"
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
    parser.add_argument(
        "--allow-component-internal",
        action="store_true",
        help=(
            "permit [export]…/[resource-new]* and [resource-drop]* imports on a"
            " resource-bearing core module; every other import still fails"
        ),
    )
    parser.add_argument(
        "--component-scope",
        action="store_true",
        help="treat the file as a component and require zero component-scope imports",
    )
    args = parser.parse_args(argv)

    allowed: set[tuple[str, str]] = set()
    for entry in args.allow_import:
        try:
            allowed.add(allow_entry(entry))
        except ValueError as error:
            parser.error(f"--allow-import {error}")

    try:
        data = args.module.read_bytes()
    except OSError as error:
        print(f"wasm imports: {args.module}: {error}", file=sys.stderr)
        return 2

    if args.component_scope:
        try:
            count = component_import_count(data)
        except WasmError as error:
            print(f"wasm imports: {args.module}: {error}", file=sys.stderr)
            return 2
        if count:
            print(
                f"wasm imports: FAIL {args.module.name}: {count} component-scope"
                " import(s); the kernel wrapper must have none",
                file=sys.stderr,
            )
            return 1
        print(f"wasm imports: ok — {args.module.name} has no component-scope imports")
        return 0

    try:
        imports, exports = parse(data)
    except WasmError as error:
        print(f"wasm imports: {args.module}: {error}", file=sys.stderr)
        return 2

    if not args.check:
        print(f"{args.module}: {len(imports)} import(s), {len(exports)} export(s)")
        for module, field in imports:
            print(f"  import {module}.{field}")
        for name in exports:
            print(f"  export {name}")
        return 0

    problems = check(
        imports,
        exports,
        allowed,
        args.require_export,
        allow_component_internal=args.allow_component_internal,
    )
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
