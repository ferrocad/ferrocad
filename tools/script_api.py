#!/usr/bin/env python3
"""Assemble the script API's generated artifacts from its schema.

Each namespace dumps itself as JSON next to its implementation:

* ``contracts/script-api/doc.json``  — ``cargo run -p ferrocad_doc_api --example schema``
* ``contracts/script-api/part.json`` — ``cargo run -p ferrocad_part --example schema``
* ``contracts/script-api/mesh.json`` — ``cargo run -p ferrocad_mesh --example schema``

A Rust test in each crate fails when the checked-in dump is stale, so those files are
the schema. This tool reads them and writes:

* ``contracts/python-api-manifest.json`` — a small **index**: the namespace names and
  where each dump lives. It does not embed the schemas, so it changes only when a
  namespace is added, not with every verb.
* ``contracts/python-api/shared-classes.json`` — the members and signatures every
  shared Python module declares: the ``Part._shared`` surface, the ``Mesh._shared``
  surface, and the ``FreeCAD`` facade's shared classes. Both engines consume those one
  sources, so this is the *presence* gate a behavioural script cannot provide: a removed
  or renamed member fails the check even if the script never exercised it.
* the JS facade (``js/ferrocad``) — generated on demand with ``--facades`` and **not
  committed**; it is a convenience over ``ferrocad.dispatch`` for addon authors.

A schema describes signatures, not behaviour: the verbs' implementations stay behind the
doorway, so a generated facade cannot drift from the implementation — only from the
schema, which is what the Rust tests and this check cover.

Usage::

    python3 tools/script_api.py              # write the committed index
    python3 tools/script_api.py --facades    # also write the JS facade (not committed)
    python3 tools/script_api.py --check      # exit 1 if the index is stale
"""

from __future__ import annotations

import argparse
import ast
import json
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SCHEMA = REPO / "contracts" / "script-api"
MANIFEST = REPO / "contracts" / "python-api-manifest.json"
SHARED_MANIFEST = REPO / "contracts" / "python-api" / "shared-classes.json"
JS = REPO / "js" / "ferrocad"

#: The namespaces, in the order the manifest lists them. Each is a file in
#: :data:`SCHEMA`, dumped by the crate that serves it.
NAMESPACES = ("doc", "part", "mesh")

#: The shared Python sources the presence gate covers, in the order it lists them.
#: ``module`` is the name the host registers the source under; ``extra`` names the
#: classes a module hands out but does not export in ``__all__`` (the facade's private
#: shared classes), so the gate can pin them too.
SHARED_SOURCES = (
    {
        "module": "Part._shared",
        "source": "python/_part_shared.py",
        "extra": (),
    },
    {
        "module": "Mesh._shared",
        "source": "python/_mesh_shared.py",
        "extra": (),
    },
    {
        "module": "FreeCAD",
        "source": "python/FreeCAD/__init__.py",
        "extra": ("_SharedObject", "_SharedDocument"),
    },
)

#: Every dumped schema carries this version; a change to the description's shape bumps
#: it, and this tool refuses a file it does not understand.
SCHEMA_VERSION = 1

#: The shared-classes manifest's own version. 2 replaced the single ``source`` with a
#: ``modules`` list when the gate widened from one shared module to three.
SHARED_SCHEMA_VERSION = 2

#: An argument kind → the TypeScript type a generated stub uses.
TS_TYPE = {
    "string": "string",
    "number": "number",
    "boolean": "boolean",
    "vector": "number[]",
    "handle": "ShapeHandle",
    "array": "unknown[]",
    "value": "unknown",
    "any": "unknown",
}


def _encode(data) -> str:
    """``data`` as the bytes-stable JSON every generated file is."""
    return json.dumps(data, sort_keys=True, ensure_ascii=False, indent=2) + "\n"


def load(name: str) -> dict:
    """One namespace's dumped schema, validated enough to generate from.

    A missing file is a setup error (the crate's example has not been run); a wrong
    version or name is a refusal, because generating from a file we do not understand
    would produce a facade that lies.
    """
    path = SCHEMA / f"{name}.json"
    try:
        schema = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise SystemExit(
            f"script api: no {path.relative_to(REPO)}; run the {name} schema example first"
        ) from None
    if schema.get("schema") != SCHEMA_VERSION:
        raise SystemExit(
            f"script api: {path.relative_to(REPO)} has schema {schema.get('schema')!r}, "
            f"expected {SCHEMA_VERSION}"
        )
    if schema.get("namespace") != name:
        raise SystemExit(
            f"script api: {path.relative_to(REPO)} names {schema.get('namespace')!r}, "
            f"expected {name!r}"
        )
    for verb in schema["verbs"]:
        for arg in verb["args"]:
            if not arg["name"].isidentifier():
                raise SystemExit(
                    f"script api: {name}.{verb['name']}: {arg['name']!r} is not an identifier"
                )
    return schema


def manifest(names: list[str]) -> str:
    """The manifest: an index of namespaces and the dump each one lives in."""
    return _encode(
        {
            "schema": SCHEMA_VERSION,
            "generated_by": "tools/script_api.py",
            "namespaces": [
                {"name": name, "schema": f"script-api/{name}.json"} for name in names
            ],
            "shared": "python-api/shared-classes.json",
        }
    )


def _signature(args: ast.arguments) -> str:
    """A function's parameter list, without the method receiver."""
    text = ast.unparse(args)
    if text == "self":
        return "()"
    if text.startswith("self, "):
        text = text[len("self, ") :]
    return f"({text})"


def _decorators(node: ast.FunctionDef) -> list[str]:
    """The decorator expressions, as source (``property``, ``X.setter``, …)."""
    return [ast.unparse(decorator) for decorator in node.decorator_list]


def _exports(tree: ast.Module) -> set[str]:
    """The names a module's ``__all__`` lists (empty when it does not declare one)."""
    for node in tree.body:
        if isinstance(node, (ast.Assign, ast.AnnAssign)):
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            if any(isinstance(t, ast.Name) and t.id == "__all__" for t in targets):
                if isinstance(node.value, (ast.List, ast.Tuple)):
                    return {
                        element.value
                        for element in node.value.elts
                        if isinstance(element, ast.Constant)
                        and isinstance(element.value, str)
                    }
    return set()


def _module_members(source: str, extra: tuple[str, ...]) -> tuple[list[dict], list[dict]]:
    """One shared module's exported classes and functions, as sorted descriptors.

    Parsed, not imported: the module imports the host's ``Part``/``Mesh``/``FreeCAD``,
    which this tool has no interpreter for. Only the members a class *declares* are
    listed, so the file is stable across interpreters and does not include inherited
    builtins.
    """
    tree = ast.parse((REPO / source).read_text(encoding="utf-8"))
    exported = _exports(tree) | set(extra)

    declared: set[str] = set()
    classes: list[dict] = []
    functions: list[dict] = []
    for node in tree.body:
        if isinstance(node, ast.ClassDef):
            declared.add(node.name)
            if node.name not in exported:
                continue
            members = [
                {
                    "name": item.name,
                    "decorators": _decorators(item),
                    "signature": _signature(item.args),
                }
                for item in node.body
                if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef))
                and (item.name == "__init__" or not item.name.startswith("_"))
            ]
            classes.append(
                {
                    "name": node.name,
                    "bases": [ast.unparse(base) for base in node.bases],
                    "members": sorted(members, key=lambda member: member["name"]),
                }
            )
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            declared.add(node.name)
            if node.name in exported:
                functions.append({"name": node.name, "signature": _signature(node.args)})

    missing = sorted(set(extra) - declared)
    if missing:
        raise SystemExit(
            f"script api: {source} no longer declares {', '.join(missing)}; "
            "update SHARED_SOURCES in tools/script_api.py"
        )

    return (
        sorted(classes, key=lambda cls: cls["name"]),
        sorted(functions, key=lambda function: function["name"]),
    )


def shared_manifest() -> str:
    """The shared surface: every exported class and function, per shared module."""
    modules = []
    for entry in SHARED_SOURCES:
        classes, functions = _module_members(entry["source"], entry["extra"])
        modules.append(
            {
                "module": entry["module"],
                "source": entry["source"],
                "classes": classes,
                "functions": functions,
            }
        )
    return _encode(
        {
            "schema": SHARED_SCHEMA_VERSION,
            "generated_by": "tools/script_api.py",
            "modules": modules,
        }
    )


def _js_object(name: str, schema: dict) -> str:
    """One namespace's facade object literal."""
    lines = [f"export const {name} = {{"]
    for verb in schema["verbs"]:
        params = ", ".join(arg["name"] for arg in verb["args"])
        args = ", ".join(arg["name"] for arg in verb["args"])
        lines.append(f"  {verb['name']}({params}) {{")
        lines.append(
            f'    return call("{schema["namespace"]}", "{verb["name"]}", {{ {args} }});'
        )
        lines.append("  },")
    lines.append("};")
    return "\n".join(lines)


def js_module(schemas: list[dict]) -> str:
    """``js/ferrocad/index.js``: the facade over ``ferrocad.dispatch``."""
    header = (
        "// Generated by tools/script_api.py from contracts/script-api/*.json.\n"
        "// Do not edit; run `python3 tools/script_api.py` instead.\n"
        "//\n"
        "// A thin facade over `ferrocad.dispatch` (the browser page installs it on\n"
        "// `globalThis.ferrocad`). Each function builds the request the raw API takes and\n"
        "// returns its response; an `undefined` argument is omitted, not sent as null.\n"
        "//\n"
        "// See contracts/python-api-manifest.json for the full signatures.\n"
        "\n"
        "function call(namespace, verb, args) {\n"
        "  const request = { namespace, call: verb };\n"
        "  for (const [key, value] of Object.entries(args)) {\n"
        "    if (value !== undefined) {\n"
        "      request[key] = value;\n"
        "    }\n"
        "  }\n"
        "  return globalThis.ferrocad.dispatch(request);\n"
        "}\n"
    )
    bodies = "\n\n".join(
        _js_object(_export_name(schema), schema) for schema in schemas
    )
    return header + "\n" + bodies + "\n"


def _export_name(schema: dict) -> str:
    """The JS identifier a namespace's facade is exported as."""
    return {"doc": "doc", "part": "Part", "mesh": "Mesh"}[schema["namespace"]]


def _ts_method(verb: dict) -> str:
    parts = []
    for arg in verb["args"]:
        optional = "" if arg["required"] else "?"
        parts.append(f"{arg['name']}{optional}: {TS_TYPE[arg['kind']]}")
    return f"  {verb['name']}({', '.join(parts)}): Response;"


def ts_declarations(schemas: list[dict]) -> str:
    """``js/ferrocad/index.d.ts``: the facade's types."""
    lines = [
        "// Generated by tools/script_api.py from contracts/script-api/*.json.",
        "// Do not edit; run `python3 tools/script_api.py` instead.",
        "",
        "/** The `{\"$\": \"shape\", \"id\": N}` handle a geometry verb answers. */",
        "export interface ShapeHandle {",
        '  $: "shape";',
        "  id: number;",
        "}",
        "",
        "/** The response envelope every verb answers. */",
        "export interface Response {",
        "  ok: boolean;",
        "  version?: number;",
        "  error?: string;",
        "  [key: string]: unknown;",
        "}",
    ]
    for schema in schemas:
        lines.append("")
        lines.append(f"/** {schema['summary']} */")
        lines.append(f"export declare const {_export_name(schema)}: {{")
        for verb in schema["verbs"]:
            lines.append(f"  /** {verb['summary']} */")
            lines.append(_ts_method(verb))
        lines.append("};")
    return "\n".join(lines) + "\n"


def build() -> tuple[dict[Path, str], dict[Path, str]]:
    """The committed files, and the JS facade to write on demand."""
    schemas = [load(name) for name in NAMESPACES]
    committed = {
        MANIFEST: manifest(NAMESPACES),
        SHARED_MANIFEST: shared_manifest(),
    }
    facades = {
        JS / "index.js": js_module(schemas),
        JS / "index.d.ts": ts_declarations(schemas),
    }
    return committed, facades


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--check",
        action="store_true",
        help="exit 1 if the generated files are stale (writes nothing)",
    )
    parser.add_argument(
        "--facades",
        action="store_true",
        help="also write the generated JS facade (js/ferrocad is not committed)",
    )
    args = parser.parse_args(argv)

    committed, facades = build()
    outputs: dict[Path, str] = dict(committed)
    if args.facades:
        outputs.update(facades)

    stale: list[Path] = []
    for target, text in outputs.items():
        current = target.read_bytes() if target.is_file() else None
        if current == text.encode("utf-8"):
            continue
        stale.append(target)
        if args.check:
            continue
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8", newline="\n")
        print(f"wrote {target.relative_to(REPO)}")

    if args.check:
        for target in stale:
            print(f"stale: {target.relative_to(REPO)}", file=sys.stderr)
        if stale:
            print(
                f"error: {len(stale)} generated file(s) out of date; "
                "run `python3 tools/script_api.py`",
                file=sys.stderr,
            )
            return 1
        print(f"script API is current ({len(outputs)} file(s))")
        return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
