#!/usr/bin/env python3
"""Generate the repetitive `ferrocad:geometry` wire plumbing from one op table.

Adding a WIT op must touch five places: the WIT world, the OCCT guest, the
generic host, the fast fixture guest, and the conformance baseline. Only the
op-specific tail of each is interesting; the rest is boilerplate. This script
owns the boilerplate: it renders fenced `BEGIN/END GENERATED` blocks in every
site from the `OPS`/`ENUMS`/`RECORDS` tables below.

    python3 tools/gen_geometry_wit.py          # rewrite the blocks
    python3 tools/gen_geometry_wit.py --check  # CI: fail if a block is stale

The blocks are ordinary source between comments, so `git diff` and `rustfmt`
see exactly what a hand edit would. A proc-macro cannot do this: `geometry.wit`
must exist on disk before `wit-bindgen::generate!` and
`wasmtime::component::bindgen!` expand.

Scope: this pass covers the **mechanical** shape-level query/read forwards. The
parametric builders (`make_loft`, `make_pipe`, `bspline_*`, …) take DTOs that
need real WIT records and are intentionally left out until their doorway demand
is clear.
"""

from __future__ import annotations

import pathlib
import re
import sys

# ---------------------------------------------------------------------------
# The declarative tables. Add an op here, not in five files.
# ---------------------------------------------------------------------------

# `kind` is the signature family the generator knows how to render:
#   option_query  trait `fn(&Shape) -> Option<T>`  -> WIT `result<option<W>, error>`
#   option_enum   trait `fn(&Shape) -> Option<&'static str>` -> WIT `option<E>`
#
# `guest_expr` is appended to `backend().<rust>(&shape)` in the guest; the
# `*_to_wit`/`*_from_wit` helpers are hand-written once per value type.
OPS = [
    dict(
        wit="static-moments",
        rust="static_moments",
        check="static_moments",
        kind="option_query",
        doc="First moments of volume `(lx, ly, lz)`, straight from the kernel.",
        wit_ret="result<option<vec3>, error>",
        trait_ret="[f64; 3]",
        guest_ret="Vec3",
        guest_expr=".map(vec3_from_array)",
        host_map="|moments| moments.map(vec3_to_array)",
    ),
    dict(
        wit="inertia-matrix",
        rust="inertia_matrix",
        check="inertia_matrix",
        kind="option_query",
        doc="The 3x3 inertia matrix in the top-left of a 4x4 (16 row-major values).",
        wit_ret="result<option<mat4x4>, error>",
        trait_ret="Matrix4",
        guest_ret="Mat4x4",
        guest_expr=".map(|matrix| mat4_to_wit(&matrix))",
        host_map="|matrix| matrix.and_then(mat4_from_wit)",
    ),
    dict(
        wit="principal-properties",
        rust="principal_properties",
        check="principal_properties",
        kind="option_query",
        doc="Principal moments, axes and radii of gyration; `none` when unmeasurable.",
        wit_ret="result<option<principal-properties>, error>",
        trait_ret="PrincipalProperties",
        guest_ret="WitPrincipalProperties",
        guest_expr=".map(|properties| principal_to_wit(&properties))",
        host_map="|properties| properties.and_then(principal_from_wit)",
    ),
    dict(
        wit="shape-type",
        rust="shape_type",
        check="shape_type",
        kind="option_enum",
        doc="The kernel's own shape type (`Solid`, `Face`, …).",
        wit_ret="option<shape-type>",
        enum="shape-type",
    ),
    dict(
        wit="orientation",
        rust="orientation",
        check="orientation",
        kind="option_enum",
        doc="The shape orientation (`Forward`, `Reversed`, `Internal`, `External`).",
        wit_ret="option<orientation>",
        enum="orientation",
    ),
]

# Closed `&'static str` sets become WIT enums so a spelling/variant drift is a
# compile error on the host (exhaustive match) and a `None` on the guest rather
# than silently passing a mismatched string over the wire.
ENUMS = {
    "shape-type": dict(
        rust="ShapeType",
        doc="The kernel's own shape type (`TopoDS_Shape::ShapeType`).",
        variants=[
            ("Compound", "compound", "Compound"),
            ("CompSolid", "comp-solid", "CompSolid"),
            ("Solid", "solid", "Solid"),
            ("Shell", "shell", "Shell"),
            ("Face", "face", "Face"),
            ("Wire", "wire", "Wire"),
            ("Edge", "edge", "Edge"),
            ("Vertex", "vertex", "Vertex"),
            ("Shape", "shape", "Shape"),
        ],
    ),
    "orientation": dict(
        rust="Orientation",
        doc="The shape orientation (`TopAbs_Orientation`).",
        variants=[
            ("Forward", "forward", "Forward"),
            ("Reversed", "reversed", "Reversed"),
            ("Internal", "internal", "Internal"),
            ("External", "external", "External"),
        ],
    ),
}

RECORDS = {
    "principal-properties": dict(
        doc=(
            "Mirrors `ferrocad_geom::PrincipalProperties`.\n"
            "\n"
            "`moments` and `radius-of-gyration` carry 3 values; `axes` carries 3\n"
            "vectors. Lists (not tuples) match `rotation.q`/`mat4x4.m`; the guest\n"
            "and host validate the lengths."
        ),
        fields=[
            ("symmetry-axis", "bool"),
            ("symmetry-point", "bool"),
            ("moments", "list<f64>"),
            ("axes", "list<vec3>"),
            ("radius-of-gyration", "list<f64>"),
        ],
    ),
}

# Names the `backend` interface already uses from `types`; generated type names
# are appended so the `use` list never drifts.
BASE_USE = [
    "error",
    "placement",
    "mat4x4",
    "vec3",
    "bounds",
    "mass-properties",
    "element-kind",
    "tessellation-options",
    "capability-set",
]

# ---------------------------------------------------------------------------
# Renderers. Each returns the text between its marker pair, fully indented.
# ---------------------------------------------------------------------------


def _doc(indent: str, text: str) -> list[str]:
    return [f"{indent}/// {line}" if line else f"{indent}///" for line in text.split("\n")]


def render_wit_types() -> str:
    lines: list[str] = []
    for name, enum in ENUMS.items():
        lines += _doc("    ", enum["doc"])
        lines.append(f"    enum {name} {{")
        for _, kebab, _ in enum["variants"]:
            lines.append(f"        {kebab},")
        lines.append("    }")
        lines.append("")
    for name, record in RECORDS.items():
        lines += _doc("    ", record["doc"])
        lines.append(f"    record {name} {{")
        for field, ty in record["fields"]:
            lines.append(f"        {field}: {ty},")
        lines.append("    }")
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_wit_use() -> str:
    ordered: list[str] = []
    for name in [*BASE_USE, *RECORDS, *ENUMS]:
        if name not in ordered:
            ordered.append(name)
    lines = ["    use types.{"]
    lines += [f"        {name}," for name in ordered]
    lines.append("    };")
    return "\n".join(lines) + "\n"


def render_wit_backend() -> str:
    lines: list[str] = []
    for op in OPS:
        lines += _doc("        ", op["doc"])
        lines.append(f"        {op['wit']}: func() -> {op['wit_ret']};")
    return "\n".join(lines) + "\n"


def render_guest() -> str:
    lines: list[str] = []
    for op in OPS:
        if op["kind"] == "option_query":
            lines += [
                f"    fn {op['rust']}(&self) -> Result<Option<{op['guest_ret']}>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        Ok(backend().{op['rust']}(&shape){op['guest_expr']})",
                "    }",
            ]
        elif op["kind"] == "option_enum":
            enum = ENUMS[op["enum"]]
            lines += [
                f"    fn {op['rust']}(&self) -> Option<{enum['rust']}> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id).ok()?;",
                f"        backend().{op['rust']}(&shape).and_then(|value| {{",
                "            Some(match value {",
            ]
            for wire, _, variant in enum["variants"]:
                lines.append(f'                "{wire}" => {enum["rust"]}::{variant},')
            lines += [
                "                _ => return None,",
                "            })",
                "        })",
                "    }",
            ]
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_host() -> str:
    lines: list[str] = []
    for op in OPS:
        if op["kind"] == "option_query":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape) -> Option<{op['trait_ret']}> {{",
                "        let access = shape_access(shape).ok()?;",
                "        self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let live = inner.live.as_mut().expect(\"ensure_live made one\");",
                "            let (resource, temporary) =",
                "                match resolve_in_job(live, token, generation, access)? {",
                "                    Ok(pair) => pair,",
                "                    Err(error) => return Ok(Err(error)),",
                "                };",
                "            let result = live",
                "                .world",
                "                .ferrocad_geometry_backend()",
                "                .shape()",
                f"                .call_{op['rust']}(&mut live.store, resource);",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                f"            Ok(result?.map_err(CallError::Guest).map({op['host_map']}))",
                "        })",
                "        .ok()",
                "        .flatten()",
                "    }",
            ]
        elif op["kind"] == "option_enum":
            enum = ENUMS[op["enum"]]
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape) -> Option<&'static str> {{",
                "        let access = shape_access(shape).ok()?;",
                f"        let value: Option<{enum['rust']}> = self",
                "            .call(move |inner| {",
                "                let token = inner.token;",
                "                let generation = inner.generation;",
                "                let live = inner.live.as_mut().expect(\"ensure_live made one\");",
                "                let (resource, temporary) =",
                "                    match resolve_in_job(live, token, generation, access)? {",
                "                        Ok(pair) => pair,",
                "                        Err(_) => return Ok(None),",
                "                    };",
                "                let result = live",
                "                    .world",
                "                    .ferrocad_geometry_backend()",
                "                    .shape()",
                f"                    .call_{op['rust']}(&mut live.store, resource);",
                "                if temporary {",
                "                    let _ = resource.resource_drop(&mut live.store);",
                "                }",
                "                result",
                "            })",
                "            .ok()?;",
                "        value.map(|value| match value {",
            ]
            for wire, _, variant in enum["variants"]:
                lines.append(f'            {enum["rust"]}::{variant} => "{wire}",')
            lines += [
                "        })",
                "    }",
            ]
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_fixture() -> str:
    lines: list[str] = []
    for op in OPS:
        if op["kind"] == "option_query":
            lines += [
                f"    fn {op['rust']}(&self) -> Result<Option<{op['guest_ret']}>, Error> {{",
                "        Ok(None)",
                "    }",
            ]
        elif op["kind"] == "option_enum":
            enum = ENUMS[op["enum"]]
            lines += [
                f"    fn {op['rust']}(&self) -> Option<{enum['rust']}> {{",
                "        None",
                "    }",
            ]
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_baseline() -> str:
    return "".join(f'    "{op["check"]}",\n' for op in OPS)


WIT = "crates/ferrocad_geom_wit/wit/geometry.wit"
GUEST = "crates/ferrocad_occt_wasm/src/geometry_wit.rs"
HOST = "crates/ferrocad_geom_wasm_host/src/geometry.rs"
FIXTURE = "crates/ferrocad_geom_wasm_host/fixtures/geometry/guest/src/lib.rs"
BASELINE = "crates/ferrocad_occt_wasm_host_wit/tests/geometry.rs"

REGIONS = [
    (WIT, "wit-types", render_wit_types),
    (WIT, "wit-use", render_wit_use),
    (WIT, "wit-backend", render_wit_backend),
    (GUEST, "guest-shape", render_guest),
    (HOST, "host-shape", render_host),
    (FIXTURE, "fixture-shape", render_fixture),
    (BASELINE, "wit-baseline", render_baseline),
]

MARKER = "tools/gen_geometry_wit.py"


def _pattern(region: str) -> re.Pattern[str]:
    tag = re.escape(f" {region} ({MARKER})")
    return re.compile(
        r"(?P<begin>[ \t]*// BEGIN GENERATED:" + tag + r"\n)"
        r"(?P<body>.*?)"
        r"(?P<end>[ \t]*// END GENERATED:" + re.escape(f" {region}") + r"\n)",
        re.S,
    )


def main(argv: list[str]) -> int:
    check = "--check" in argv
    root = pathlib.Path(__file__).resolve().parent.parent

    stale: list[str] = []
    for rel_path in dict.fromkeys(path for path, _, _ in REGIONS):
        path = root / rel_path
        original = path.read_text()
        text = original
        for region_path, region, renderer in REGIONS:
            if region_path != rel_path:
                continue
            pattern = _pattern(region)
            match = pattern.search(text)
            if match is None:
                sys.exit(f"missing BEGIN/END GENERATED block for {region!r} in {rel_path}")
            text = text[: match.start()] + match.group("begin") + renderer() + match.group("end") + text[match.end() :]
        if text == original:
            continue
        if check:
            stale.append(rel_path)
        else:
            path.write_text(text)
            print(f"updated {rel_path}")

    if not check:
        return 0
    if stale:
        for rel_path in stale:
            print(f"stale generated block: {rel_path}")
        print("run: python3 tools/gen_geometry_wit.py")
        return 1
    print(f"geometry generated blocks are current ({len(OPS)} ops)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
