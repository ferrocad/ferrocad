#!/usr/bin/env python3
"""Assert the OCCT kernel op registry is in lockstep across its code surfaces.

The registry in ``ferrocad_occt_wasm_abi`` is the single source of truth for the
``Op`` enum, its opcode map and its request/response layout. Three surfaces
consume it, each still hand-written per op:

* the ABI registry (``crates/ferrocad_occt_wasm_abi/src/lib.rs``);
* the guest dispatch (``crates/ferrocad_occt_wasm/src/kernel_abi.rs``);
* the host proxy (``impl GeometryBackend for OcctWasmBackend`` in
  ``crates/ferrocad_occt_wasm_host/src/lib.rs``).

They skew easily. The counts at the time of writing were 15 / 13 / 14, which is
correct once the two ``Internal`` ops (``ping``, ``drop_shape``) and the non-op
``capabilities`` method are accounted for. This gate makes that accounting
explicit and fails on any real skew:

* every registry op has exactly one guest dispatch arm;
* every ``Trait`` op has exactly one host proxy method, and every host method
  wires the matching op;
* no surface names an op outside the registry, and no ``Internal`` op appears in
  the trait proxy.

Usage::

    python3 tools/wasm_ops.py            # print the registry table
    python3 tools/wasm_ops.py --check    # CI: fail on any skew

It parses source, so it needs no toolchain and runs in ``preflight``.
"""

from __future__ import annotations

import argparse
import re
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ABI = ROOT / "crates/ferrocad_occt_wasm_abi/src/lib.rs"
GUEST = ROOT / "crates/ferrocad_occt_wasm/src/kernel_abi.rs"
HOST = ROOT / "crates/ferrocad_occt_wasm_host/src/lib.rs"

REGISTRY_MARKER = "op_registry! {"
GUEST_MARKER = "fn dispatch("
HOST_MARKER = "impl GeometryBackend for OcctWasmBackend"

#: A trait method the host implements locally; it is not a wire op.
CAPABILITIES = "capabilities"

ENTRY = re.compile(
    r"^([A-Z][A-Za-z0-9_]*) = (\d+), \"([^\"]*)\", (Trait|Internal), "
    r"req = \"([^\"]*)\", resp = \"([^\"]*)\"$"
)
OP_REF = re.compile(r"abi::Op::([A-Z][A-Za-z0-9_]*)")
METHOD = re.compile(r"(?m)^    fn ([a-z_][a-z0-9_]*)\(")


@dataclass(frozen=True)
class Entry:
    variant: str
    code: int
    name: str
    kind: str
    request: str
    response: str


def read(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def parse_registry(text: str) -> list[Entry]:
    """Parse the ``op_registry! { ... }`` invocation."""
    start = text.index(REGISTRY_MARKER) + len(REGISTRY_MARKER)
    captured: list[str] = []
    for line in text[start:].splitlines()[1:]:
        stripped = line.strip()
        if stripped == "}":
            break
        if stripped.startswith("//"):
            continue
        captured.append(stripped)
    entries: list[Entry] = []
    for raw in " ".join(captured).split(";"):
        raw = raw.strip()
        if not raw:
            continue
        match = ENTRY.match(raw)
        if not match:
            raise ValueError(f"unparseable registry entry: {raw!r}")
        variant, code, name, kind, request, response = match.groups()
        entries.append(Entry(variant, int(code), name, kind, request, response))
    if not entries:
        raise ValueError("the op registry is empty")
    return entries


def block_after(text: str, marker: str) -> str:
    """The source from ``marker`` to the first top-level closing brace.

    Relies on rustfmt keeping a top-level ``}`` in column 0; every nested brace
    is indented, so this needs no brace-counting scanner.
    """
    start = text.index(marker)
    end = text.index("\n}\n", start)
    return text[start : end + 3]


def method_chunks(text: str) -> dict[str, str]:
    """Split an impl block into ``method name -> method source``."""
    starts = list(METHOD.finditer(text))
    chunks: dict[str, str] = {}
    for index, match in enumerate(starts):
        end = starts[index + 1].start() if index + 1 < len(starts) else len(text)
        chunks[match.group(1)] = text[match.start() : end]
    return chunks


def pascal(name: str) -> str:
    """``from_step_bytes`` -> ``FromStepBytes``."""
    return "".join(part[:1].upper() + part[1:] for part in name.split("_") if part)


def check(
    registry: list[Entry],
    guest_ops: set[str],
    host_ops: set[str],
    chunks: dict[str, str],
) -> list[str]:
    """Return every lockstep problem, empty when the surfaces agree."""
    problems: list[str] = []

    by_variant: dict[str, Entry] = {}
    codes: dict[int, str] = {}
    names: dict[str, str] = {}
    for entry in registry:
        if entry.variant in by_variant:
            problems.append(f"duplicate variant {entry.variant}")
        by_variant[entry.variant] = entry
        if entry.code in codes:
            problems.append(
                f"duplicate opcode {entry.code}: {codes[entry.code]} and {entry.variant}"
            )
        codes[entry.code] = entry.variant
        if entry.name in names:
            problems.append(f"duplicate wire name {entry.name!r}")
        names[entry.name] = entry.variant

    trait = {entry.variant for entry in registry if entry.kind == "Trait"}
    internal = {entry.variant for entry in registry if entry.kind == "Internal"}

    for variant in sorted(set(by_variant) - guest_ops):
        problems.append(f"registry op {variant} has no guest dispatch arm")
    for variant in sorted(guest_ops - set(by_variant)):
        problems.append(f"guest dispatch references unknown op {variant}")

    for variant in sorted(trait - host_ops):
        problems.append(f"trait op {variant} has no host proxy method")
    for variant in sorted(host_ops - trait):
        if variant in internal:
            problems.append(f"host proxy references internal op {variant}")
        else:
            problems.append(f"host proxy references unknown op {variant}")

    trait_names = {by_variant[variant].name for variant in trait}
    methods = set(chunks) - {CAPABILITIES}
    for name in sorted(trait_names - methods):
        problems.append(f"trait op {name!r} has no host method")
    for name in sorted(methods - trait_names):
        problems.append(f"host method {name!r} backs no trait op")
    for name, body in sorted(chunks.items()):
        if name == CAPABILITIES:
            continue
        refs = set(OP_REF.findall(body))
        expected = pascal(name)
        if refs != {expected}:
            wired = sorted(refs) if refs else "no op"
            problems.append(f"host method {name!r} wires {wired}, expected {expected}")

    return problems


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check", action="store_true", help="fail on any registry skew (CI)"
    )
    args = parser.parse_args(argv)

    try:
        registry = parse_registry(read(ABI))
        guest_ops = set(OP_REF.findall(block_after(read(GUEST), GUEST_MARKER)))
        host_block = block_after(read(HOST), HOST_MARKER)
        host_ops = set(OP_REF.findall(host_block))
        chunks = method_chunks(host_block)
    except (OSError, ValueError) as error:
        print(f"wasm ops: {error}", file=sys.stderr)
        return 2

    trait = [entry for entry in registry if entry.kind == "Trait"]
    internal = [entry for entry in registry if entry.kind == "Internal"]
    methods = len([name for name in chunks if name != CAPABILITIES])

    if not args.check:
        print("op  kind      wire name            request -> response")
        for entry in registry:
            print(
                f"{entry.code:>2}  {entry.kind:<8}  {entry.name:<18}  "
                f"{entry.request} -> {entry.response}"
            )
        print(
            f"\n{len(registry)} ops: {len(trait)} trait, {len(internal)} internal"
        )
        print(f"guest dispatch: {len(guest_ops)} op(s)")
        print(f"host proxy:     {len(host_ops)} op(s), {methods} method(s) (+{CAPABILITIES})")
        return 0

    problems = check(registry, guest_ops, host_ops, chunks)
    if problems:
        print("wasm ops: FAIL", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1

    print(
        f"wasm ops: ok - {len(registry)} ops ({len(trait)} trait, {len(internal)} internal); "
        f"guest dispatch {len(guest_ops)}/{len(registry)}; "
        f"host proxy {len(host_ops)}/{len(trait)}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
