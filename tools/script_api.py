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
* ``crates/ferrocad_shell_js/src/facade.js`` — the JS language facade
  (``ferrocad.doc`` / ``.Part`` / ``.Mesh``), evaluated by both JS hosts after they
  install the kernel, plus ``facade.d.ts`` for editors. It is generated from the same
  schemas, so a verb reaches JS with no hand-written wrapper.

A schema describes signatures, not behaviour: the verbs' implementations stay behind the
doorway, so a generated facade cannot drift from the implementation — only from the
schema, which is what the Rust tests and this check cover.

Usage::

    python3 tools/script_api.py              # write every generated file
    python3 tools/script_api.py --check      # exit 1 if one is stale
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
#: The language facade ships beside the JS host because that crate is what evaluates
#: it, and the crate is published (an `include_str!` must stay inside the package).
JS_HOST = REPO / "crates" / "ferrocad_shell_js" / "src"
FACADE = JS_HOST / "facade.js"
DECLARATIONS = JS_HOST / "facade.d.ts"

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

#: An argument kind → the TypeScript type a generated stub uses. A ``handle`` is
#: namespace-specific and mapped in :func:`_ts_type`.
TS_TYPE = {
    "string": "string",
    "number": "number",
    "boolean": "boolean",
    "vector": "number[]",
    "array": "unknown[]",
    "value": "unknown",
    "any": "unknown",
}

#: The name a namespace's verbs hang off (`ferrocad.Part`, `ferrocad.doc`).
JS_EXPORT = {"doc": "doc", "part": "Part", "mesh": "Mesh"}

#: ECMAScript words a parameter may not be called (strict mode refuses `arguments`
#: and `eval` too). A schema that grew one would generate a syntax error instead of a
#: facade, so the generator refuses it by name.
JS_RESERVED = frozenset(
    "break case catch class const continue debugger default delete do else enum export "
    "extends false finally for function if import in instanceof new null return super "
    "switch this throw true try typeof var void while with yield let static implements "
    "interface package private protected public await arguments eval".split()
)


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
            if arg["name"] in JS_RESERVED:
                raise SystemExit(
                    f"script api: {name}.{verb['name']}: {arg['name']!r} is a JS reserved "
                    "word, so the facade cannot take it as a parameter"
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


def _ts_type(namespace: str, kind: str) -> str:
    """An argument kind as the TypeScript type a generated declaration uses."""
    if kind == "handle":
        return "ShapeHandle" if namespace == "part" else "MeshHandle"
    return TS_TYPE[kind]


def _js_comment(text: str) -> str:
    """``text`` safe inside a ``/** … */`` block."""
    return text.replace("*/", "* /")


FACADE_PRELUDE = """\
// Generated by tools/script_api.py from contracts/script-api/*.json.
// Do not edit; run `python3 tools/script_api.py` instead.
//
// The language facade over the one doorway: `ferrocad.doc`, `ferrocad.Part` and
// `ferrocad.Mesh`, one function per verb, so a JS workbench writes
// `ferrocad.Part.makeCylinder(4, 10)` instead of spelling a request object. A host
// evaluates this after installing the kernel (`ferrocad.call` / `ferrocad.dispatch`):
// `WebPage` in the browser and `EnginePage` over QuickJS both read it from the host's
// `FACADE`, so a page never needs a second copy or an import resolver.
//
// A call goes over `dispatch` when the page has the value form and over `call` + JSON
// when it only has the text form. A refusal throws the host's message, and a call
// answers the verb's `result` — the contract `Part.call` has in Python. An `undefined`
// argument is omitted rather than sent as null, so the verb's default applies.
"""

FACADE_OPEN = """\
(function (ferrocad) {
  "use strict";
  if (!ferrocad || typeof ferrocad.call !== "function") {
    return;
  }

  /** One doorway request: the verb's `result`, or a throw when the host refused. */
  function send(namespace, verb, args) {
    var request = { namespace: namespace, call: verb };
    for (var key in args) {
      if (Object.prototype.hasOwnProperty.call(args, key) && args[key] !== undefined) {
        request[key] = args[key];
      }
    }
    var answer =
      typeof ferrocad.dispatch === "function"
        ? ferrocad.dispatch(request)
        : JSON.parse(ferrocad.call(JSON.stringify(request)));
    if (!answer || answer.ok !== true) {
      throw new Error(
        (answer && answer.error) || "the " + namespace + "." + verb + " call failed"
      );
    }
    return answer.result;
  }
"""

FACADE_CLOSE = """\
})(typeof globalThis === "undefined" ? undefined : globalThis.ferrocad);
"""


def _js_function(namespace: str, verb: dict) -> list[str]:
    """One verb as a facade method with its documented signature."""
    params = ", ".join(arg["name"] for arg in verb["args"])
    pairs = ", ".join(f"{arg['name']}: {arg['name']}" for arg in verb["args"])
    lines = ["    /**", f"     * {_js_comment(verb['summary'])}"]
    for arg in verb["args"]:
        note = f" (default {arg['default']})" if arg["default"] is not None else ""
        lines.append(
            f"     * @param {{{_ts_type(namespace, arg['kind'])}}} {arg['name']} "
            f"{_js_comment(arg['summary'])}{note}"
        )
    lines.append(f"     * @returns {{unknown}} {_js_comment(verb['result'])}")
    lines.append("     */")
    lines.append(f"    {verb['name']}: function ({params}) {{")
    args = f"{{ {pairs} }}" if pairs else "{}"
    lines.append(f'      return send("{namespace}", "{verb["name"]}", {args});')
    lines.append("    },")
    return lines


def js_facade(schemas: list[dict]) -> str:
    """``facade.js``: the namespaces installed on the page's ``ferrocad`` object."""
    blocks = [FACADE_PRELUDE.rstrip("\n"), FACADE_OPEN.rstrip("\n")]
    for schema in schemas:
        lines = [
            f"  /** {_js_comment(schema['summary'])} */",
            f"  ferrocad.{JS_EXPORT[schema['namespace']]} = {{",
        ]
        for verb in schema["verbs"]:
            lines.extend(_js_function(schema["namespace"], verb))
        lines.append("  };")
        blocks.append("\n".join(lines))
    blocks.append(FACADE_CLOSE.rstrip("\n"))
    return "\n\n".join(blocks) + "\n"


def _ts_method(namespace: str, verb: dict) -> list[str]:
    """One verb as a declared facade method."""
    params = ", ".join(
        f"{arg['name']}{'' if arg['required'] else '?'}: {_ts_type(namespace, arg['kind'])}"
        for arg in verb["args"]
    )
    return [
        "  /**",
        f"   * {_js_comment(verb['summary'])}",
        f"   * @returns {{unknown}} {_js_comment(verb['result'])}",
        "   */",
        f"  {verb['name']}({params}): unknown;",
    ]


TS_PRELUDE = """\
// Generated by tools/script_api.py from contracts/script-api/*.json.
// Do not edit; run `python3 tools/script_api.py` instead.
//
// The types of the language facade a host installs as `ferrocad.doc`, `.Part` and
// `.Mesh`: argument names, optionality and kinds come from the same schema the JS
// file is generated from. A verb answers the doorway `result`, which the schema
// describes in prose rather than as a type, so it is `unknown`.
"""

TS_HANDLES = """\
/** A shape parked in the handle table (`{"$": "shape", "id": N}`). */
export interface ShapeHandle {
  $: "shape";
  id: number;
  /** The kernel's topology kind, when it tagged the handle (`Solid`, `Face`, …). */
  shapeType?: string;
}

/** A mesh parked in the handle table (`{"$": "mesh", "id": N}`). */
export interface MeshHandle {
  $: "mesh";
  id: number;
}
"""


def ts_declarations(schemas: list[dict]) -> str:
    """``facade.d.ts``: the facade's types, and the global they describe."""
    blocks = [TS_PRELUDE.rstrip("\n"), TS_HANDLES.rstrip("\n")]
    for schema in schemas:
        namespace = schema["namespace"]
        interface = f"{JS_EXPORT[namespace].capitalize()}Facade"
        lines = [
            f"/** {_js_comment(schema['summary'])} */",
            f"export interface {interface} {{",
        ]
        for verb in schema["verbs"]:
            lines.extend(_ts_method(namespace, verb))
        lines.append("}")
        blocks.append("\n".join(lines))
    api = [
        "/** The page object a host installs: the kernel and the facade. */",
        "export interface FerroCadApi {",
        "  /** JSON text in and out. */",
        "  call(request: string): string;",
        "  /** A value in and out, on a host that has the value form. */",
        "  dispatch?(request: unknown): unknown;",
        "  overlay(spec: string): void;",
        "  view(request: string): void;",
        "  dialog(spec: string): void;",
    ]
    for schema in schemas:
        name = JS_EXPORT[schema["namespace"]]
        api.append(f"  {name}: {name.capitalize()}Facade;")
    api.append("}")
    api.append("")
    api.append("declare global {")
    api.append("  var ferrocad: FerroCadApi;")
    api.append("}")
    blocks.append("\n".join(api))
    return "\n\n".join(blocks) + "\n"


def build() -> dict[Path, str]:
    """Every generated file, keyed by where it is written."""
    schemas = [load(name) for name in NAMESPACES]
    return {
        MANIFEST: manifest(NAMESPACES),
        SHARED_MANIFEST: shared_manifest(),
        FACADE: js_facade(schemas),
        DECLARATIONS: ts_declarations(schemas),
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--check",
        action="store_true",
        help="exit 1 if the generated files are stale (writes nothing)",
    )
    args = parser.parse_args(argv)

    outputs = build()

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
