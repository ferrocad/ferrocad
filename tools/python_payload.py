#!/usr/bin/env python3
"""Keep the vendored Python pack in sync with the workspace's ``python/`` tree.

``ferrocad_python_payload`` carries the files ``ferrocad_shell_pywasm`` and
``ferrocad_shell_rust`` embed, plus the app scripts an embedded runtime can boot
(``ferrocad_shell``, ``ferrocad_parametric``, ``ferrocad_simplecad`` and the
``Sketcher`` module): ``include_str!`` cannot reach outside a crate's package root,
and a published ``.crate`` contains only its own directory. This tool copies them
(``--sync``) and fails when they drift (``--check``).

Usage::

    python3 tools/python_payload.py --check
    python3 tools/python_payload.py --sync
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SOURCE = REPO / "python"
PAYLOAD = REPO / "crates" / "ferrocad_python_payload" / "payload"

# The exact files the two shell crates embed. Keep this list equal to the
# `include_str!`/`include_bytes!` calls in `ferrocad_python_payload`.
FILES = (
    "ferrocad_shell/Sample.FCStd",
    "ferrocad_shell/__init__.py",
    "ferrocad_shell/catalog.json",
    "_part_shared.py",
    "_mesh_shared.py",
    "FreeCAD/__init__.py",
    "FreeCAD/Base.py",
    "FreeCAD/Units.py",
    "FreeCAD/Console.py",
    "FreeCAD/_view_style.py",
    "FerroCADGui/__init__.py",
    "FreeCADGui/__init__.py",
    "FreeCADGui/draft.py",
    "FerroCAD/__init__.py",
    "FerroCAD/_params.py",
    "FerroCAD/_grid.py",
    "FerroCAD/_axis.py",
    "FerroCAD/_gizmo.py",
    "Sketcher/__init__.py",
    "ferrocad_parametric/__init__.py",
    "ferrocad_simplecad/__init__.py",
    "ferrocad_sculpt/__init__.py",
    "Sculpt/__init__.py",
    "Sculpt/commands.py",
    "Sculpt/display.py",
    "Sculpt/interaction.py",
    "Sculpt/objects.py",
    "Sculpt/patches.py",
    "Sculpt/subdivision.py",
)


def present() -> list[str]:
    """Every file currently under the payload root, as repo-relative paths."""
    return sorted(
        path.relative_to(PAYLOAD).as_posix()
        for path in PAYLOAD.rglob("*")
        if path.is_file()
    )


def sync() -> int:
    for rel in FILES:
        destination = PAYLOAD / rel
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes((SOURCE / rel).read_bytes())
    for rel in present():
        if rel not in FILES:
            (PAYLOAD / rel).unlink()
            print(f"removed stale: crates/ferrocad_python_payload/payload/{rel}")
    print(f"copied {len(FILES)} file(s) into crates/ferrocad_python_payload/payload")
    return 0


def check() -> int:
    stale: list[str] = []
    for rel in FILES:
        source = SOURCE / rel
        vendored = PAYLOAD / rel
        if not source.is_file():
            print(f"missing source: python/{rel}", file=sys.stderr)
            stale.append(rel)
        elif not vendored.is_file() or vendored.read_bytes() != source.read_bytes():
            stale.append(rel)
    for rel in present():
        if rel not in FILES:
            stale.append(rel)
    if stale:
        for rel in stale:
            print(
                f"stale: crates/ferrocad_python_payload/payload/{rel}", file=sys.stderr
            )
        print("run `python3 tools/python_payload.py --sync`", file=sys.stderr)
        return 1
    print(f"python payload is current ({len(FILES)} file(s))")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--check", action="store_true", help="fail when stale")
    action.add_argument("--sync", action="store_true", help="copy from python/")
    arguments = parser.parse_args()
    return sync() if arguments.sync else check()


if __name__ == "__main__":
    raise SystemExit(main())
