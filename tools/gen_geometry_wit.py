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

Scope: this pass covers the **mechanical** shape-level read/query/transform
forwards, the DTO-free modeling/I-O group (`common`, `chamfer`,
`revolve`, `general_fuse`, `make_compound`, the BREP/STEP readers, `ancestors`
and `continuity`), and the primitive constructors (`make_sphere`,
`make_cylinder`, `make_cone`, `make_vertex`). The parametric builders
(`make_loft`, `make_pipe`,
`bspline_*`, …) take DTOs that need real WIT records and are intentionally left
out until their doorway demand is clear, as are the ops whose wire shape is
still a design decision (see the module notes below each excluded trait method).
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys
import tempfile

# ---------------------------------------------------------------------------
# The declarative tables. Add an op here, not in five files.
# ---------------------------------------------------------------------------

# `kind` is the signature family the generator knows how to render:
#   option_query     trait `fn(&Shape) -> Option<T>`           -> WIT `result<option<W>, error>`
#   option_enum      trait `fn(&Shape) -> Option<&'static str>` -> WIT `option<E>`
#   shape_transform  trait `fn(&Shape, …) -> Result<Shape>`    -> WIT `result<shape, error>`
#   option_shape     trait `fn(&Shape) -> Option<Shape>`       -> WIT `result<option<shape>, error>`
#   option_op_shape  trait `fn(&Shape) -> Option<OpResult>`    -> WIT `result<option<shape>, error>`
#   shape_list       trait `fn(&Shape) -> Vec<Shape>`          -> WIT `result<list<shape>, error>`
#   shape_list_str   as `shape_list` plus a `string` parameter
#   option_vec3      trait `fn(&Shape) -> Option<Vector3>`     -> WIT `result<option<vec3>, error>`
#   option_bounds    trait `fn(&Shape, bool, bool) -> Option<(Vector3, Vector3)>`
#   value_result     trait `fn(&Shape, …) -> Result<T>`        -> WIT `result<W, error>`
#   bool_other       trait `fn(&Shape, &Shape) -> Result<bool>` -> WIT `result<bool, error>`
#   dist_to_shape    trait `fn(&Shape, &Shape) -> Result<ShapeDistance>`
#   binary_op_result trait `fn(&Shape, &Shape, f64) -> Result<OpResult>`
#   chamfer          trait `fn(&Shape, &[ElementRef], f64, Option<f64>) -> Result<OpResult>`
#   revolve          trait `fn(&Shape, Vector3, Vector3, f64) -> Result<Shape>`
#   element_ref_query trait `fn(&Shape, &ElementRef, ElementKind) -> Vec<ElementRef>`
#   continuity_query trait `fn(&Shape, &ElementRef, &ElementRef) -> Option<Continuity>`
#   shape_list_input trait `fn(&[Shape], …) -> Result<Shape>` / `Result<(Shape, …)>`
#                    (a `backend`-interface function, not a shape method)
#   top_level_loader trait `fn(&[u8] | &str) -> Result<Shape>` (a `backend` function)
#   constructor      trait `fn(&self, scalars, Vector3) -> Result<Shape>` (a
#                    primitive builder: same wire shape as a loader, no input
#                    shape, so it renders through the loader path)
#
# `params` entries are
#   (wit_name, wit_type, guest_name, guest_type, host_name, host_type)
# so a kebab-case WIT spelling can differ from the Rust identifiers, and a guest
# takes the WIT value by value while the host takes the trait reference.
#
# `guest_call`/`host_call` are the argument lists appended after the shape (and
# after the resource in the host); they default to the parameter names.
# `guest_expr`/`host_map` translate a `value_result` return value.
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
    # --- transforms (shape in, shape out) ----------------------------------
    dict(
        wit="relocate",
        rust="relocate",
        check="relocate",
        kind="shape_transform",
        doc="Move by a **rigid** placement, keeping the kernel's native identity.",
        params=[
            ("placement", "placement", "placement", "WitPlacement", "placement", "&Placement")
        ],
        guest_call="&to_placement(placement)?",
        host_prelude=["let placement = to_wit_placement(placement);"],
        host_call="&placement",
    ),
    dict(
        wit="transform",
        rust="transform",
        check="transform",
        kind="shape_transform",
        doc="Apply a 4x4 similarity matrix to the shape.",
        params=[("matrix", "mat4x4", "matrix", "Mat4x4", "matrix", "&Matrix4")],
        guest_prelude=[
            "let values: [f64; 16] = matrix.m.try_into().map_err(|_| {",
            '    invalid(WitInvalidReason::Other, "matrix must have 16 values")',
            "})?;",
        ],
        guest_call="&Matrix4 { m: values }",
        host_prelude=["let matrix = WitMat4x4 { m: matrix.m.to_vec() };"],
        host_call="&matrix",
    ),
    dict(
        wit="general-transform",
        rust="general_transform",
        check="general_transform",
        kind="shape_transform",
        doc="Apply a general affine matrix to the underlying geometry.",
        params=[("matrix", "mat4x4", "matrix", "Mat4x4", "matrix", "&Matrix4")],
        guest_prelude=[
            "let values: [f64; 16] = matrix.m.try_into().map_err(|_| {",
            '    invalid(WitInvalidReason::Other, "matrix must have 16 values")',
            "})?;",
        ],
        guest_call="&Matrix4 { m: values }",
        host_prelude=["let matrix = WitMat4x4 { m: matrix.m.to_vec() };"],
        host_call="&matrix",
    ),
    dict(
        wit="sew",
        rust="sew",
        check="sew",
        kind="shape_transform",
        doc="Sew the faces into shells, joining boundaries within `tolerance`.",
        params=[("tolerance", "f64", "tolerance", "f64", "tolerance", "f64")],
        guest_call="tolerance",
        host_call="tolerance",
    ),
    dict(
        wit="reversed",
        rust="reversed",
        check="reversed",
        kind="shape_transform",
        doc="A copy with the reversed orientation.",
    ),
    dict(
        wit="edge-first-vertex",
        rust="edge_first_vertex",
        check="edge_first_vertex",
        kind="shape_transform",
        doc="The vertex an edge starts at in its own orientation.",
    ),
    dict(
        wit="edge-last-vertex",
        rust="edge_last_vertex",
        check="edge_last_vertex",
        kind="shape_transform",
        doc="The vertex an edge ends at in its own orientation.",
    ),
    # --- shape-valued queries ----------------------------------------------
    dict(
        wit="outer-wire",
        rust="outer_wire",
        check="outer_wire",
        kind="option_shape",
        doc="The outer boundary wire of a face.",
    ),
    dict(
        wit="clean",
        rust="clean",
        check="clean",
        kind="option_shape",
        doc="A copy with redundant edges/faces unified.",
    ),
    dict(
        wit="refine",
        rust="refine",
        check="refine",
        kind="option_op_shape",
        doc="A copy with redundant edges unified (lineage stays host-side).",
    ),
    dict(
        wit="children",
        rust="children",
        check="children",
        kind="shape_list",
        doc="The immediate sub-shapes, one topological level down.",
    ),
    dict(
        wit="sub-shapes-of-type",
        rust="sub_shapes_of_type",
        check=None,
        kind="shape_list_str",
        doc="The sub-shapes of an aggregate kernel shape type (`Compound`, `CompSolid`).",
        params=[("kind", "string", "kind", "String", "kind", "&str")],
        host_call="&kind",
    ),
    # --- vector-valued queries ---------------------------------------------
    dict(
        wit="vertex-point",
        rust="vertex_point",
        check="vertex_point",
        kind="option_vec3",
        doc="The point of a vertex shape.",
    ),
    dict(
        wit="line-direction",
        rust="line_direction",
        check="line_direction",
        kind="option_vec3",
        doc="The direction of a straight edge.",
    ),
    dict(
        wit="planar-normal",
        rust="planar_normal",
        check="planar_normal",
        kind="option_vec3",
        doc="The normal of the plane a planar shape lies in.",
    ),
    dict(
        wit="optimal-bounds",
        rust="optimal_bounds",
        check="optimal_bounds",
        kind="option_bounds",
        doc="The tight bounds from `BRepBndLib::AddOptimal`.",
        params=[
            (
                "use-triangulation",
                "bool",
                "use_triangulation",
                "bool",
                "use_triangulation",
                "bool",
            ),
            ("use-tolerance", "bool", "use_tolerance", "bool", "use_tolerance", "bool"),
        ],
        guest_call="use_triangulation, use_tolerance",
        host_call="use_triangulation, use_tolerance",
    ),
    # --- scalar and record-valued parameter queries ------------------------
    dict(
        wit="edge-parameter-range",
        rust="edge_parameter_range",
        check="edge_parameter_range",
        kind="value_result",
        doc="The parameter range `(first, last)` of an edge.",
        wit_ret="result<parameter-range, error>",
        trait_ret="(f64, f64)",
        guest_ret="ParameterRange",
        guest_expr="ParameterRange { first: value.0, last: value.1 }",
        host_map="|range| (range.first, range.last)",
        fixture_expr="ParameterRange { first: 0.0, last: 1.0 }",
    ),
    dict(
        wit="face-parameter-range",
        rust="face_parameter_range",
        check="face_parameter_range",
        kind="value_result",
        doc="The `(u0, u1, v0, v1)` parameter bounds of a face's boundary.",
        wit_ret="result<parameter-bounds, error>",
        trait_ret="(f64, f64, f64, f64)",
        guest_ret="ParameterBounds",
        guest_expr=(
            "ParameterBounds { u0: value.0, u1: value.1, v0: value.2, v1: value.3 }"
        ),
        host_map="|bounds| (bounds.u0, bounds.u1, bounds.v0, bounds.v1)",
        fixture_expr="ParameterBounds { u0: 0.0, u1: 1.0, v0: 0.0, v1: 1.0 }",
    ),
    dict(
        wit="surface-bounds",
        rust="surface_bounds",
        check="surface_bounds",
        kind="value_result",
        doc="The untrimmed parameter bounds of a face's underlying surface.",
        wit_ret="result<parameter-bounds, error>",
        trait_ret="(f64, f64, f64, f64)",
        guest_ret="ParameterBounds",
        guest_expr=(
            "ParameterBounds { u0: value.0, u1: value.1, v0: value.2, v1: value.3 }"
        ),
        host_map="|bounds| (bounds.u0, bounds.u1, bounds.v0, bounds.v1)",
        fixture_expr="ParameterBounds { u0: 0.0, u1: 1.0, v0: 0.0, v1: 1.0 }",
    ),
    dict(
        wit="surface-periodicity",
        rust="surface_periodicity",
        check="surface_periodicity",
        kind="value_result",
        doc="A face's surface periodicity `(u, v, u-period, v-period)`.",
        wit_ret="result<surface-periodicity, error>",
        trait_ret="(bool, bool, f64, f64)",
        guest_ret="SurfacePeriodicity",
        guest_expr=(
            "SurfacePeriodicity { u_periodic: value.0, v_periodic: value.1, "
            "u_period: value.2, v_period: value.3 }"
        ),
        host_map=(
            "|periodicity| (periodicity.u_periodic, periodicity.v_periodic, "
            "periodicity.u_period, periodicity.v_period)"
        ),
        fixture_expr=(
            "SurfacePeriodicity { u_periodic: false, v_periodic: false, "
            "u_period: 0.0, v_period: 0.0 }"
        ),
    ),
    dict(
        wit="face-is-part-of-domain",
        rust="face_is_part_of_domain",
        check="face_is_part_of_domain",
        kind="value_result",
        doc="Whether `(u, v)` lies inside a face's trimmed domain.",
        wit_ret="result<bool, error>",
        trait_ret="bool",
        guest_ret="bool",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="true",
        params=[("u", "f64", "u", "f64", "u", "f64"), ("v", "f64", "v", "f64", "v", "f64")],
        guest_call="u, v",
        host_call="u, v",
    ),
    dict(
        wit="edge-value-at",
        rust="edge_value_at",
        check="edge_value_at",
        kind="value_result",
        doc="The 3D point of an edge at curve parameter `t`.",
        wit_ret="result<vec3, error>",
        trait_ret="Vector3",
        guest_ret="Vec3",
        guest_expr="to_vector(value)",
        host_map="from_wit_vec3",
        fixture_expr="Vec3 { x: 0.0, y: 0.0, z: 0.0 }",
        params=[("t", "f64", "t", "f64", "t", "f64")],
        guest_call="t",
        host_call="t",
    ),
    dict(
        wit="edge-derivative-at",
        rust="edge_derivative_at",
        check="edge_derivative_at",
        kind="value_result",
        doc="The derivative of order `order` of an edge's curve at `t`.",
        wit_ret="result<vec3, error>",
        trait_ret="Vector3",
        guest_ret="Vec3",
        guest_expr="to_vector(value)",
        host_map="from_wit_vec3",
        fixture_expr="Vec3 { x: 0.0, y: 0.0, z: 0.0 }",
        params=[
            ("t", "f64", "t", "f64", "t", "f64"),
            ("order", "s32", "order", "i32", "order", "i32"),
        ],
        guest_call="t, order",
        host_call="t, order",
    ),
    dict(
        wit="edge-curvature-at",
        rust="edge_curvature_at",
        check="edge_curvature_at",
        kind="value_result",
        doc="The curvature of an edge's curve at parameter `t`.",
        wit_ret="result<f64, error>",
        trait_ret="f64",
        guest_ret="f64",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="0.0",
        params=[("t", "f64", "t", "f64", "t", "f64")],
        guest_call="t",
        host_call="t",
    ),
    dict(
        wit="edge-parameter-by-length",
        rust="edge_parameter_by_length",
        check="edge_parameter_by_length",
        kind="value_result",
        doc="The curve parameter `length` along an edge from its first parameter.",
        wit_ret="result<f64, error>",
        trait_ret="f64",
        guest_ret="f64",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="0.0",
        params=[
            ("length", "f64", "length", "f64", "length", "f64"),
            ("tolerance", "f64", "tolerance", "f64", "tolerance", "f64"),
        ],
        guest_call="length, tolerance",
        host_call="length, tolerance",
    ),
    dict(
        wit="edge-discretize",
        rust="edge_discretize",
        check="edge_discretize",
        kind="value_result",
        doc="Sample an edge into points.",
        wit_ret="result<list<vec3>, error>",
        trait_ret="Vec<Vector3>",
        guest_ret="Vec<Vec3>",
        guest_expr="value.into_iter().map(to_vector).collect()",
        host_map="|points| points.into_iter().map(from_wit_vec3).collect()",
        fixture_expr="Vec::new()",
        params=[
            ("mode", "s32", "mode", "i32", "mode", "i32"),
            ("value", "f64", "value", "f64", "value", "f64"),
            ("curvature", "f64", "curvature", "f64", "curvature", "f64"),
            ("minimum", "s32", "minimum", "i32", "minimum", "i32"),
            ("first", "f64", "first", "f64", "first", "f64"),
            ("last", "f64", "last", "f64", "last", "f64"),
        ],
        guest_call="mode, value, curvature, minimum, first, last",
        host_call="mode, value, curvature, minimum, first, last",
    ),
    dict(
        wit="face-value-at",
        rust="face_value_at",
        check="face_value_at",
        kind="value_result",
        doc="The 3D point of a face at surface parameters `(u, v)`.",
        wit_ret="result<vec3, error>",
        trait_ret="Vector3",
        guest_ret="Vec3",
        guest_expr="to_vector(value)",
        host_map="from_wit_vec3",
        fixture_expr="Vec3 { x: 0.0, y: 0.0, z: 0.0 }",
        params=[("u", "f64", "u", "f64", "u", "f64"), ("v", "f64", "v", "f64", "v", "f64")],
        guest_call="u, v",
        host_call="u, v",
    ),
    dict(
        wit="face-curvature-at",
        rust="face_curvature_at",
        check="face_curvature_at",
        kind="value_result",
        doc="The `(min, max)` principal curvatures of a face at `(u, v)`.",
        wit_ret="result<min-max, error>",
        trait_ret="(f64, f64)",
        guest_ret="MinMax",
        guest_expr="MinMax { min: value.0, max: value.1 }",
        host_map="|pair| (pair.min, pair.max)",
        fixture_expr="MinMax { min: 0.0, max: 0.0 }",
        params=[("u", "f64", "u", "f64", "u", "f64"), ("v", "f64", "v", "f64", "v", "f64")],
        guest_call="u, v",
        host_call="u, v",
    ),
    dict(
        wit="face-derivative-at",
        rust="face_derivative_at",
        check="face_derivative_at",
        kind="value_result",
        doc="The partial derivatives `(du, dv)` of order `order` of a face at `(u, v)`.",
        wit_ret="result<derivatives, error>",
        trait_ret="(Vector3, Vector3)",
        guest_ret="Derivatives",
        guest_expr="Derivatives { du: to_vector(value.0), dv: to_vector(value.1) }",
        host_map="|pair| (from_wit_vec3(pair.du), from_wit_vec3(pair.dv))",
        fixture_expr=(
            "Derivatives { du: Vec3 { x: 0.0, y: 0.0, z: 0.0 }, "
            "dv: Vec3 { x: 0.0, y: 0.0, z: 0.0 } }"
        ),
        params=[
            ("u", "f64", "u", "f64", "u", "f64"),
            ("v", "f64", "v", "f64", "v", "f64"),
            ("order", "s32", "order", "i32", "order", "i32"),
        ],
        guest_call="u, v, order",
        host_call="u, v, order",
    ),
    dict(
        wit="face-uv-nodes",
        rust="face_uv_nodes",
        check="face_uv_nodes",
        kind="value_result",
        doc="The `(u, v)` nodes of a face's triangulation.",
        wit_ret="result<list<uv>, error>",
        trait_ret="Vec<(f64, f64)>",
        guest_ret="Vec<Uv>",
        guest_expr="value.into_iter().map(|(u, v)| Uv { u, v }).collect()",
        host_map="|nodes| nodes.into_iter().map(|uv| (uv.u, uv.v)).collect()",
        fixture_expr="Vec::new()",
    ),
    dict(
        wit="surface-normal",
        rust="surface_normal",
        check="surface_normal",
        kind="value_result",
        doc="The unit normal of a face's underlying surface at `(u, v)`.",
        wit_ret="result<vec3, error>",
        trait_ret="Vector3",
        guest_ret="Vec3",
        guest_expr="to_vector(value)",
        host_map="from_wit_vec3",
        fixture_expr="Vec3 { x: 0.0, y: 0.0, z: 1.0 }",
        params=[("u", "f64", "u", "f64", "u", "f64"), ("v", "f64", "v", "f64", "v", "f64")],
        guest_call="u, v",
        host_call="u, v",
    ),
    dict(
        wit="surface-parameter",
        rust="surface_parameter",
        check="surface_parameter",
        kind="value_result",
        doc="The `(u, v)` of `point` on a face's surface.",
        wit_ret="result<uv, error>",
        trait_ret="(f64, f64)",
        guest_ret="Uv",
        guest_expr="Uv { u: value.0, v: value.1 }",
        host_map="|uv| (uv.u, uv.v)",
        fixture_expr="Uv { u: 0.0, v: 0.0 }",
        params=[("point", "vec3", "point", "Vec3", "point", "Vector3")],
        guest_call="to_wit_vec3(point)",
        host_call="to_wit_vec3(point)",
    ),
    dict(
        wit="surface-curvature",
        rust="surface_curvature",
        check="surface_curvature",
        kind="value_result",
        doc="The `(min, max)` principal curvatures of a face's surface at `(u, v)`.",
        wit_ret="result<min-max, error>",
        trait_ret="(f64, f64)",
        guest_ret="MinMax",
        guest_expr="MinMax { min: value.0, max: value.1 }",
        host_map="|pair| (pair.min, pair.max)",
        fixture_expr="MinMax { min: 0.0, max: 0.0 }",
        params=[("u", "f64", "u", "f64", "u", "f64"), ("v", "f64", "v", "f64", "v", "f64")],
        guest_call="u, v",
        host_call="u, v",
    ),
    # --- remaining scalar queries -----------------------------------------
    dict(
        wit="global-tolerance",
        rust="global_tolerance",
        check="global_tolerance",
        kind="value_result",
        doc="The average, maximum or minimum tolerance over the sub-shapes.",
        wit_ret="result<f64, error>",
        trait_ret="f64",
        guest_ret="f64",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="0.0",
        params=[("mode", "s32", "mode", "i32", "mode", "i32")],
        guest_call="mode",
        host_call="mode",
    ),
    dict(
        wit="is-closed",
        rust="is_closed",
        check="is_closed",
        kind="value_result",
        doc="Whether the shape is closed.",
        wit_ret="result<bool, error>",
        trait_ret="bool",
        guest_ret="bool",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="true",
    ),
    # --- two-shape queries -------------------------------------------------
    dict(
        wit="is-equal",
        rust="is_equal",
        check="is_equal",
        kind="bool_other",
        doc="Whether two shapes share TShape, location **and** orientation.",
    ),
    dict(
        wit="is-partner",
        rust="is_partner",
        check="is_partner",
        kind="bool_other",
        doc="Whether two shapes share the same TShape, whatever their locations.",
    ),
    dict(
        wit="dist-to-shape",
        rust="dist_to_shape",
        check="dist_to_shape",
        kind="dist_to_shape",
        doc="The minimum distance between two shapes and the closest point on each.",
    ),
    # --- second wave: remaining mechanical transforms and reads -------------
    dict(
        wit="to-nurbs",
        rust="to_nurbs",
        check="to_nurbs",
        kind="shape_transform",
        doc="Convert every curve and surface to its NURBS form.",
    ),
    dict(
        wit="complement",
        rust="complement",
        check="complement",
        kind="shape_transform",
        doc="A copy with the complement of the shape orientation.",
    ),
    dict(
        wit="shell-free-edges",
        rust="shell_free_edges",
        check="shell_free_edges",
        kind="shape_transform",
        doc="The boundary edges of a shell that have one adjacent face.",
    ),
    dict(
        wit="face-validate",
        rust="face_validate",
        check="face_validate",
        kind="shape_transform",
        doc="A repaired copy of a face.",
    ),
    dict(
        wit="fix-shape",
        rust="fix_shape",
        check="fix_shape",
        kind="shape_transform",
        doc="Repair the shape with the kernel's shape fixer.",
        params=[
            ("precision", "f64", "precision", "f64", "precision", "f64"),
            ("min-tolerance", "f64", "min_tolerance", "f64", "min_tolerance", "f64"),
            ("max-tolerance", "f64", "max_tolerance", "f64", "max_tolerance", "f64"),
        ],
        guest_call="precision, min_tolerance, max_tolerance",
        host_call="precision, min_tolerance, max_tolerance",
    ),
    dict(
        wit="connect-edges-to-wires",
        rust="connect_edges_to_wires",
        check="connect_edges_to_wires",
        kind="shape_transform",
        doc="Connect the shape's edges into wires within `tolerance`.",
        params=[
            ("shared", "bool", "shared", "bool", "shared", "bool"),
            ("tolerance", "f64", "tolerance", "f64", "tolerance", "f64"),
        ],
        guest_call="shared, tolerance",
        host_call="shared, tolerance",
    ),
    dict(
        wit="split-edge",
        rust="split_edge",
        check="split_edge",
        kind="shape_transform",
        doc="Split an edge at `parameters`, returning a chain of edges.",
        params=[
            ("parameters", "list<f64>", "parameters", "Vec<f64>", "parameters", "&[f64]")
        ],
        guest_call="&parameters",
        host_prelude=["let parameters = parameters.to_vec();"],
        host_call="&parameters",
    ),
    dict(
        wit="with-orientation",
        rust="with_orientation",
        check="with_orientation",
        kind="shape_transform",
        doc="A copy with a new orientation (`Forward`, `Reversed`, …).",
        params=[
            ("orientation", "string", "orientation", "String", "orientation", "&str")
        ],
        guest_call="&orientation",
        host_prelude=["let orientation = orientation.to_string();"],
        host_call="&orientation",
    ),
    dict(
        wit="section",
        rust="section",
        check="section",
        kind="shape_other",
        doc="The intersection of the shape and `other`.",
    ),
    dict(
        wit="slice",
        rust="slice",
        check="slice",
        kind="result_shape_list",
        doc="The wires where the shape meets a plane.",
        params=[
            ("direction", "vec3", "direction", "Vec3", "direction", "Vector3"),
            ("distance", "f64", "distance", "f64", "distance", "f64"),
        ],
        guest_call="to_wit_vec3(direction), distance",
        host_call="to_wit_vec3(direction), distance",
    ),
    dict(
        wit="is-seam",
        rust="is_seam",
        check="is_seam",
        kind="bool_other",
        doc="Whether an edge is a seam of `face`.",
    ),
    dict(
        wit="is-inside",
        rust="is_inside",
        check="is_inside",
        kind="value_result",
        doc="Whether `point` lies inside the shape.",
        wit_ret="result<bool, error>",
        trait_ret="bool",
        guest_ret="bool",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="false",
        params=[
            ("point", "vec3", "point", "Vec3", "point", "Vector3"),
            ("tolerance", "f64", "tolerance", "f64", "tolerance", "f64"),
            ("check-face", "bool", "check_face", "bool", "check_face", "bool"),
        ],
        guest_call="to_wit_vec3(point), tolerance, check_face",
        host_call="to_wit_vec3(point), tolerance, check_face",
    ),
    dict(
        wit="face-normal-at",
        rust="face_normal_at",
        check="face_normal_at",
        kind="value_result",
        doc="The outward unit surface normal of a face at `(u, v)`.",
        wit_ret="result<vec3, error>",
        trait_ret="Vector3",
        guest_ret="Vec3",
        guest_expr="to_vector(value)",
        host_map="from_wit_vec3",
        fixture_expr="Vec3 { x: 0.0, y: 0.0, z: 1.0 }",
        params=[("u", "f64", "u", "f64", "u", "f64"), ("v", "f64", "v", "f64", "v", "f64")],
        guest_call="u, v",
        host_call="u, v",
    ),
    dict(
        wit="brep-string",
        rust="brep_string",
        check="brep_string",
        kind="value_result",
        doc="The kernel's ASCII BREP text for the shape.",
        wit_ret="result<string, error>",
        trait_ret="String",
        guest_ret="String",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="String::new()",
    ),
    dict(
        wit="dump-string",
        rust="dump_string",
        check="dump_string",
        kind="value_result",
        doc="The `BRepTools::Dump` text of the shape.",
        wit_ret="result<string, error>",
        trait_ret="String",
        guest_ret="String",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="String::new()",
    ),
    dict(
        wit="brep-binary",
        rust="brep_binary",
        check="brep_binary",
        kind="value_result",
        doc="The kernel's binary BREP bytes for the shape.",
        wit_ret="result<list<u8>, error>",
        trait_ret="Vec<u8>",
        guest_ret="Vec<u8>",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="Vec::new()",
    ),
    dict(
        wit="step-bytes",
        rust="step_bytes",
        check="step_bytes",
        kind="value_result",
        doc="The shape serialized as STEP bytes.",
        wit_ret="result<list<u8>, error>",
        trait_ret="Vec<u8>",
        guest_ret="Vec<u8>",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="Vec::new()",
    ),
    dict(
        wit="iges-bytes",
        rust="iges_bytes",
        check="iges_bytes",
        kind="value_result",
        doc="The shape serialized as IGES bytes.",
        wit_ret="result<list<u8>, error>",
        trait_ret="Vec<u8>",
        guest_ret="Vec<u8>",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="Vec::new()",
    ),
    dict(
        wit="stl-bytes",
        rust="stl_bytes",
        check="stl_bytes",
        kind="value_result",
        doc="The shape as binary STL, meshed with `deflection`.",
        wit_ret="result<list<u8>, error>",
        trait_ret="Vec<u8>",
        guest_ret="Vec<u8>",
        guest_expr="value",
        host_map="|value| value",
        fixture_expr="Vec::new()",
        params=[("deflection", "f64", "deflection", "f64", "deflection", "f64")],
        guest_call="deflection",
        host_call="deflection",
    ),
    dict(
        wit="tolerance-in",
        rust="tolerance_in",
        check="tolerance_in",
        kind="result_shape_list",
        doc="The sub-shapes whose tolerance lies within `[minimum, maximum]`.",
        params=[
            ("minimum", "f64", "minimum", "f64", "minimum", "f64"),
            ("maximum", "f64", "maximum", "f64", "maximum", "f64"),
            ("kind", "tolerance-kind", "kind", "WitToleranceKind", "kind", "ToleranceKind"),
        ],
        guest_call="minimum, maximum, to_tolerance_kind(kind)",
        host_prelude=["let kind = to_wit_tolerance_kind(kind);"],
        host_call="minimum, maximum, kind",
    ),
    dict(
        wit="tolerance-over",
        rust="tolerance_over",
        check="tolerance_over",
        kind="result_shape_list",
        doc="The sub-shapes whose tolerance is greater than `value`.",
        params=[
            ("value", "f64", "value", "f64", "value", "f64"),
            ("kind", "tolerance-kind", "kind", "WitToleranceKind", "kind", "ToleranceKind"),
        ],
        guest_call="value, to_tolerance_kind(kind)",
        host_prelude=["let kind = to_wit_tolerance_kind(kind);"],
        host_call="value, kind",
    ),
    dict(
        wit="child-shapes-of-type",
        rust="child_shapes_of_type",
        check="child_shapes_of_type",
        kind="result_shape_list",
        doc="The sub-shapes of `kind`, minus those with an ancestor of type `avoid`.",
        params=[
            ("kind", "string", "kind", "String", "kind", "&str"),
            (
                "avoid",
                "option<string>",
                "avoid",
                "Option<String>",
                "avoid",
                "Option<&str>",
            ),
        ],
        guest_call="&kind, avoid.as_deref()",
        host_prelude=[
            "let kind = kind.to_string();",
            "let avoid = avoid.map(str::to_string);",
        ],
        host_call="&kind, avoid.as_deref()",
    ),
    # --- modeling and I/O (DTO-free) ---------------------------------------
    dict(
        wit="common",
        rust="common",
        check="common",
        kind="binary_op_result",
        doc="Boolean intersection with `other` (lineage stays host-side).",
        params=[("tolerance", "f64", "tolerance", "f64", "tolerance", "f64")],
        guest_call="tolerance",
        host_call="tolerance",
    ),
    dict(
        wit="chamfer",
        rust="chamfer",
        check="chamfer",
        kind="chamfer",
        doc="Chamfer `edges` by `d1`, or the two-distance form when `d2` is present.",
        params=[
            ("edges", "list<string>", "edges", "Vec<String>", "edges", "&[ElementRef]"),
            ("d1", "f64", "d1", "f64", "d1", "f64"),
            ("d2", "option<f64>", "d2", "Option<f64>", "d2", "Option<f64>"),
        ],
    ),
    dict(
        wit="revolve",
        rust="revolve",
        check="revolve",
        kind="revolve",
        doc="Revolve about the axis through `center` along `axis` by `angle` radians.",
        params=[
            ("center", "vec3", "center", "Vec3", "center", "Vector3"),
            ("axis", "vec3", "axis", "Vec3", "axis", "Vector3"),
            ("angle", "f64", "angle", "f64", "angle", "f64"),
        ],
        guest_call="to_wit_vec3(center), to_wit_vec3(axis), angle",
        host_prelude=[
            "let center = to_wit_vec3(center);",
            "let axis = to_wit_vec3(axis);",
        ],
        host_call="center, axis, angle",
    ),
    dict(
        wit="general-fuse",
        rust="general_fuse",
        check="general_fuse",
        kind="shape_list_input",
        doc="Fuse `shapes`; the combined shape crosses the wire, lineage stays host-side.",
        tolerance=True,
        lineage=True,
    ),
    dict(
        wit="make-compound",
        rust="make_compound",
        check="make_compound",
        kind="shape_list_input",
        doc="A compound of `shapes`.",
    ),
    dict(
        wit="from-step-bytes",
        rust="from_step_bytes",
        check="from_step_bytes",
        kind="top_level_loader",
        doc="Read a shape from STEP bytes.",
        params=[("bytes", "list<u8>", "bytes", "Vec<u8>", "bytes", "&[u8]")],
        guest_call="&bytes",
        host_prelude=["let bytes = bytes.to_vec();"],
        host_call="&bytes",
    ),
    dict(
        wit="from-brep-string",
        rust="from_brep_string",
        check="from_brep_string",
        kind="top_level_loader",
        doc="Read a shape from ASCII BREP text.",
        params=[("brep", "string", "brep", "String", "brep", "&str")],
        guest_call="&brep",
        host_prelude=["let brep = brep.to_string();"],
        host_call="&brep",
    ),
    dict(
        wit="from-brep-binary",
        rust="from_brep_binary",
        check="from_brep_binary",
        kind="top_level_loader",
        doc="Read a shape from binary BREP bytes.",
        params=[("bytes", "list<u8>", "bytes", "Vec<u8>", "bytes", "&[u8]")],
        guest_call="&bytes",
        host_prelude=["let bytes = bytes.to_vec();"],
        host_call="&bytes",
    ),
    dict(
        wit="ancestors",
        rust="ancestors",
        check="ancestors",
        kind="element_ref_query",
        doc="The sub-elements of `kind` related to the named `element`.",
        params=[
            ("element", "string", "element", "String", "element", "&ElementRef"),
            ("kind", "element-kind", "kind", "WitElementKind", "kind", "ElementKind"),
        ],
    ),
    dict(
        wit="continuity",
        rust="continuity",
        check="continuity",
        kind="continuity_query",
        doc="How smoothly two named elements meet, when they are adjacent.",
        params=[
            ("a", "string", "a", "String", "a", "&ElementRef"),
            ("b", "string", "b", "String", "b", "&ElementRef"),
        ],
    ),
    # --- primitive constructors (no shape input, no DTO) -------------------
    dict(
        wit="make-sphere",
        rust="make_sphere",
        check="make_sphere",
        kind="constructor",
        doc="A sphere of `radius` centred at `center`.",
        params=[
            ("radius", "f64", "radius", "f64", "radius", "f64"),
            ("center", "vec3", "center", "Vec3", "center", "Vector3"),
        ],
        guest_call="radius, to_wit_vec3(center)",
        host_call="radius, to_wit_vec3(center)",
    ),
    dict(
        wit="make-cylinder",
        rust="make_cylinder",
        check="make_cylinder",
        kind="constructor",
        doc="A cylinder of `radius` and `height`, growing from `base` along `direction`.",
        params=[
            ("radius", "f64", "radius", "f64", "radius", "f64"),
            ("height", "f64", "height", "f64", "height", "f64"),
            ("base", "vec3", "base", "Vec3", "base", "Vector3"),
            ("direction", "vec3", "direction", "Vec3", "direction", "Vector3"),
        ],
        guest_call="radius, height, to_wit_vec3(base), to_wit_vec3(direction)",
        host_call="radius, height, to_wit_vec3(base), to_wit_vec3(direction)",
    ),
    dict(
        wit="make-cone",
        rust="make_cone",
        check="make_cone",
        kind="constructor",
        doc="A (truncated) cone: `radius1` at `base`, `radius2` at `base + height * direction`.",
        params=[
            ("radius1", "f64", "radius1", "f64", "radius1", "f64"),
            ("radius2", "f64", "radius2", "f64", "radius2", "f64"),
            ("height", "f64", "height", "f64", "height", "f64"),
            ("base", "vec3", "base", "Vec3", "base", "Vector3"),
            ("direction", "vec3", "direction", "Vec3", "direction", "Vector3"),
        ],
        guest_call="radius1, radius2, height, to_wit_vec3(base), to_wit_vec3(direction)",
        host_call="radius1, radius2, height, to_wit_vec3(base), to_wit_vec3(direction)",
    ),
    dict(
        wit="make-vertex",
        rust="make_vertex",
        check="make_vertex",
        kind="constructor",
        doc="A vertex at `point`.",
        params=[("point", "vec3", "point", "Vec3", "point", "Vector3")],
        guest_call="to_wit_vec3(point)",
        host_call="to_wit_vec3(point)",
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
    "tolerance-kind": dict(
        rust="ToleranceKind",
        doc="Which sub-shapes a tolerance query selects (`ferrocad_geom::ToleranceKind`).",
        variants=[
            ("All", "all", "All"),
            ("Vertex", "vertex", "Vertex"),
            ("Edge", "edge", "Edge"),
            ("Face", "face", "Face"),
            ("Wire", "wire", "Wire"),
            ("Shell", "shell", "Shell"),
            ("Solid", "solid", "Solid"),
        ],
    ),
    "continuity": dict(
        rust="Continuity",
        doc="How smoothly two elements meet (`ferrocad_geom::Continuity`).",
        variants=[
            ("C0", "c0", "C0"),
            ("G1", "g1", "G1"),
            ("C1", "c1", "C1"),
            ("G2", "g2", "G2"),
            ("C2", "c2", "C2"),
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
    "parameter-range": dict(
        doc="A curve parameter range `(first, last)`.",
        fields=[("first", "f64"), ("last", "f64")],
    ),
    "parameter-bounds": dict(
        doc="A surface parameter rectangle `(u0, u1, v0, v1)`.",
        fields=[("u0", "f64"), ("u1", "f64"), ("v0", "f64"), ("v1", "f64")],
    ),
    "min-max": dict(
        doc="A `(min, max)` pair of curvature values.",
        fields=[("min", "f64"), ("max", "f64")],
    ),
    "uv": dict(
        doc="A surface parameter pair `(u, v)`.",
        fields=[("u", "f64"), ("v", "f64")],
    ),
    "surface-periodicity": dict(
        doc="Surface periodicity: flags and periods, `(u, v)` order.",
        fields=[
            ("u-periodic", "bool"),
            ("v-periodic", "bool"),
            ("u-period", "f64"),
            ("v-period", "f64"),
        ],
    ),
    "derivatives": dict(
        doc="The partial derivatives `(du, dv)` of a surface.",
        fields=[("du", "vec3"), ("dv", "vec3")],
    ),
    "shape-distance": dict(
        doc="Mirrors `ferrocad_geom::ShapeDistance`.",
        fields=[("distance", "f64"), ("first", "vec3"), ("second", "vec3")],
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
    # Hand-written in `types` (variants, which the record/enum renderer does not
    # emit), but the backend's DTO ops use them.
    "edge-curve",
    "surface-data",
    "surface-spec",
    "pcurve-data",
    "bspline-surface-data",
    "nurbs-curve",
    "bspline-edit",
    "triangle",
]

# Ops that are functions on the `backend` interface itself (a shape list, raw
# bytes or primitive scalars in), not methods on a `shape` resource. They are
# rendered into the `*-component` regions instead of the `*-shape` regions.
# `constructor` shares the loader rendering: both call a backend-interface
# function that builds a shape from non-shape arguments.
TOP_LEVEL_KINDS = {"shape_list_input", "top_level_loader", "constructor"}


def _resource_ops() -> list[dict]:
    return [op for op in OPS if op["kind"] not in TOP_LEVEL_KINDS]


def _top_ops() -> list[dict]:
    return [op for op in OPS if op["kind"] in TOP_LEVEL_KINDS]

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


def _wit_params(op: dict) -> str:
    if op["kind"] in ("bool_other", "dist_to_shape", "shape_other"):
        return "other: borrow<shape>"
    if op["kind"] == "binary_op_result":
        rest = ", ".join(f"{wit}: {ty}" for wit, ty, *_ in op.get("params", []))
        return f"other: borrow<shape>, {rest}" if rest else "other: borrow<shape>"
    return ", ".join(f"{wit}: {ty}" for wit, ty, *_ in op.get("params", []))


def _guest_params(op: dict) -> str:
    return "".join(f", {name}: {ty}" for _, _, name, ty, _, _ in op.get("params", []))


def _host_params(op: dict) -> str:
    return "".join(f", {name}: {ty}" for _, _, _, _, name, ty in op.get("params", []))


def _fixture_params(op: dict) -> str:
    # The fixture imports the WIT types by their WIT names (`Placement`,
    # `ElementKind`), and its stubs never read their arguments; the leading `_`
    # keeps the build quiet.
    remap = {"WitPlacement": "Placement", "WitElementKind": "ElementKind"}
    return "".join(
        f", _{name}: {remap.get(ty, ty)}"
        for _, _, name, ty, _, _ in op.get("params", [])
    )


def _guest_call(op: dict) -> str:
    if "guest_call" in op:
        return op["guest_call"]
    return ", ".join(name for _, _, name, _, _, _ in op.get("params", []))


def _host_call(op: dict) -> str:
    if "host_call" in op:
        return op["host_call"]
    return ", ".join(name for _, _, _, _, name, _ in op.get("params", []))


def _with_args(call: str, args: str) -> str:
    return f"{call}, {args}" if args else call


_WIT_RETURNS = {
    "shape_transform": "result<shape, error>",
    "option_shape": "result<option<shape>, error>",
    "option_op_shape": "result<option<shape>, error>",
    "shape_list": "result<list<shape>, error>",
    "shape_list_str": "result<list<shape>, error>",
    "result_shape_list": "result<list<shape>, error>",
    "option_vec3": "result<option<vec3>, error>",
    "option_bounds": "result<option<bounds>, error>",
    "bool_other": "result<bool, error>",
    "dist_to_shape": "result<shape-distance, error>",
    "shape_other": "result<shape, error>",
    "binary_op_result": "result<shape, error>",
    "chamfer": "result<shape, error>",
    "revolve": "result<shape, error>",
    "element_ref_query": "result<list<string>, error>",
    "continuity_query": "option<continuity>",
    "shape_list_input": "result<shape, error>",
    "top_level_loader": "result<shape, error>",
    "constructor": "result<shape, error>",
}


def _wit_ret(op: dict) -> str:
    return op.get("wit_ret") or _WIT_RETURNS[op["kind"]]


def render_wit_backend() -> str:
    lines: list[str] = []
    for op in _resource_ops():
        lines += _doc("        ", op["doc"])
        lines.append(f"        {op['wit']}: func({_wit_params(op)}) -> {_wit_ret(op)};")
    return "\n".join(lines) + "\n"


def render_wit_backend_top() -> str:
    lines: list[str] = []
    for op in _top_ops():
        lines += _doc("    ", op["doc"])
        if op["kind"] == "shape_list_input":
            extra = ", tolerance: f64" if op.get("tolerance") else ""
            lines.append(
                f"    {op['wit']}: func(shapes: list<borrow<shape>>{extra}) -> result<shape, error>;"
            )
        else:
            lines.append(f"    {op['wit']}: func({_wit_params(op)}) -> {_wit_ret(op)};")
    return "\n".join(lines) + "\n"


def _guest_call_expr(op: dict) -> str:
    args = _guest_call(op)
    return _with_args(f"GeometryBackend::{op['rust']}(&backend(), &shape", args) + ")"


def render_guest() -> str:
    lines: list[str] = []
    for op in _resource_ops():
        kind = op["kind"]
        params = _guest_params(op)
        if kind == "binary_op_result":
            args = _guest_call(op)
            tail = f", {args}" if args else ""
            lines += [
                f"    fn {op['rust']}(&self, other: ShapeBorrow<'_>{params}) -> Result<ShapeHandle, Error> {{",
                "        ensure_initialised();",
                "        let a = arena_get(self.id)?;",
                "        let b = arena_get(other.get::<ShapeRecord>().id)?;",
                f"        let result = GeometryBackend::{op['rust']}(&backend(), &a, &b{tail})",
                "            .map_err(error_to_wit)?;",
                "        Ok(arena_insert(result.shape))",
                "    }",
            ]
        elif kind == "chamfer":
            lines += [
                f"    fn {op['rust']}(&self, edges: Vec<String>, d1: f64, d2: Option<f64>) -> Result<ShapeHandle, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                "        let available = backend().elements(&shape, GeomElementKind::Edge);",
                "        let mut references = Vec::with_capacity(edges.len());",
                "        for name in &edges {",
                "            let found = available",
                "                .iter()",
                "                .find(|element| &element.name == name)",
                "                .ok_or_else(|| {",
                "                    invalid(",
                "                        WitInvalidReason::EdgeNotOnShape,",
                '                        &format!("unknown edge {name}"),',
                "                    )",
                "                })?;",
                "            references.push(ferrocad_geom::ElementRef {",
                "                shape: found.shape.clone(),",
                "                name: found.name.clone(),",
                "            });",
                "        }",
                f"        let result = GeometryBackend::{op['rust']}(&backend(), &shape, &references, d1, d2)",
                "            .map_err(error_to_wit)?;",
                "        Ok(arena_insert(result.shape))",
                "    }",
            ]
        elif kind == "revolve":
            args = _guest_call(op)
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<ShapeHandle, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        let result = GeometryBackend::{op['rust']}(&backend(), &shape, {args})",
                "            .map_err(error_to_wit)?;",
                "        Ok(arena_insert(result))",
                "    }",
            ]
        elif kind == "element_ref_query":
            lines += [
                f"    fn {op['rust']}(&self, element: String, kind: WitElementKind) -> Result<Vec<String>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                "        let resolved = backend().resolve(&shape, &element).ok_or_else(|| {",
                "            invalid(",
                "                WitInvalidReason::UnresolvableElement,",
                '                &format!("no element named {element}"),',
                "            )",
                "        })?;",
                "        let reference = ferrocad_geom::ElementRef {",
                "            shape: resolved,",
                "            name: element,",
                "        };",
                f"        Ok(backend().{op['rust']}(&shape, &reference, to_element_kind(kind))",
                "            .into_iter()",
                "            .map(|element| element.name)",
                "            .collect())",
                "    }",
            ]
        elif kind == "continuity_query":
            lines += [
                f"    fn {op['rust']}(&self, a: String, b: String) -> Option<WitContinuity> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id).ok()?;",
                "        let first = backend().resolve(&shape, &a)?;",
                "        let second = backend().resolve(&shape, &b)?;",
                "        let first = ferrocad_geom::ElementRef { shape: first, name: a };",
                "        let second = ferrocad_geom::ElementRef { shape: second, name: b };",
                f"        GeometryBackend::{op['rust']}(&backend(), &shape, &first, &second)",
                "            .map(to_wit_continuity)",
                "    }",
            ]
        elif kind == "option_query":
            lines += [
                f"    fn {op['rust']}(&self) -> Result<Option<{op['guest_ret']}>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        Ok(GeometryBackend::{op['rust']}(&backend(), &shape){op['guest_expr']})",
                "    }",
            ]
        elif kind == "option_enum":
            enum = ENUMS[op["enum"]]
            lines += [
                f"    fn {op['rust']}(&self) -> Option<{enum['rust']}> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id).ok()?;",
                f"        GeometryBackend::{op['rust']}(&backend(), &shape).and_then(|value| {{",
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
        elif kind == "shape_transform":
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<ShapeHandle, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
            ]
            lines += [f"        {line}" for line in op.get("guest_prelude", [])]
            lines += [
                f"        let result = {_guest_call_expr(op)}.map_err(error_to_wit)?;",
                "        Ok(arena_insert(result))",
                "    }",
            ]
        elif kind == "option_shape":
            lines += [
                f"    fn {op['rust']}(&self) -> Result<Option<ShapeHandle>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        Ok(GeometryBackend::{op['rust']}(&backend(), &shape).map(arena_insert))",
                "    }",
            ]
        elif kind == "option_op_shape":
            lines += [
                f"    fn {op['rust']}(&self) -> Result<Option<ShapeHandle>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        Ok(GeometryBackend::{op['rust']}(&backend(), &shape).map(|result| arena_insert(result.shape)))",
                "    }",
            ]
        elif kind in ("shape_list", "shape_list_str"):
            if kind == "shape_list_str":
                call = "GeometryBackend::%s(&backend(), &shape, &kind)" % op["rust"]
            else:
                call = _guest_call_expr(op)
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<Vec<ShapeHandle>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        Ok({call}.into_iter().map(arena_insert).collect())",
                "    }",
            ]
        elif kind == "result_shape_list":
            call = _guest_call_expr(op)
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<Vec<ShapeHandle>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        let value = {call}.map_err(error_to_wit)?;",
                "        Ok(value.into_iter().map(arena_insert).collect())",
                "    }",
            ]
        elif kind == "option_vec3":
            lines += [
                f"    fn {op['rust']}(&self) -> Result<Option<Vec3>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        Ok(GeometryBackend::{op['rust']}(&backend(), &shape).map(to_vector))",
                "    }",
            ]
        elif kind == "option_bounds":
            args = _guest_call(op)
            call = _with_args(f"GeometryBackend::{op['rust']}(&backend(), &shape", args) + ")"
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<Option<Bounds>, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
                f"        Ok({call}.map(|(min, max)| Bounds {{",
                "            min: to_vector(min),",
                "            max: to_vector(max),",
                "        }))",
                "    }",
            ]
        elif kind == "value_result":
            call = _guest_call_expr(op)
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<{op['guest_ret']}, Error> {{",
                "        ensure_initialised();",
                "        let shape = arena_get(self.id)?;",
            ]
            lines += [f"        {line}" for line in op.get("guest_prelude", [])]
            lines += [
                f"        let value = {call}.map_err(error_to_wit)?;",
                f"        Ok({op['guest_expr']})",
                "    }",
            ]
        elif kind == "bool_other":
            lines += [
                f"    fn {op['rust']}(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {{",
                "        ensure_initialised();",
                "        let a = arena_get(self.id)?;",
                "        let b = arena_get(other.get::<ShapeRecord>().id)?;",
                f"        GeometryBackend::{op['rust']}(&backend(), &a, &b).map_err(error_to_wit)",
                "    }",
            ]
        elif kind == "dist_to_shape":
            lines += [
                "    fn dist_to_shape(&self, other: ShapeBorrow<'_>) -> Result<ShapeDistance, Error> {",
                "        ensure_initialised();",
                "        let a = arena_get(self.id)?;",
                "        let b = arena_get(other.get::<ShapeRecord>().id)?;",
                "        GeometryBackend::dist_to_shape(&backend(), &a, &b).map_err(error_to_wit).map(|distance| {",
                "            ShapeDistance {",
                "                distance: distance.distance,",
                "                first: to_vector(distance.first),",
                "                second: to_vector(distance.second),",
                "            }",
                "        })",
                "    }",
            ]
        elif kind == "shape_other":
            lines += [
                f"    fn {op['rust']}(&self, other: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {{",
                "        ensure_initialised();",
                "        let a = arena_get(self.id)?;",
                "        let b = arena_get(other.get::<ShapeRecord>().id)?;",
                f"        let result = GeometryBackend::{op['rust']}(&backend(), &a, &b).map_err(error_to_wit)?;",
                "        Ok(arena_insert(result))",
                "    }",
            ]
        else:
            raise SystemExit(f"unknown op kind {kind!r} for {op['wit']!r}")
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_guest_component() -> str:
    lines: list[str] = []
    for op in _top_ops():
        kind = op["kind"]
        if kind in ("top_level_loader", "constructor"):
            params = _guest_params(op).lstrip(", ")
            args = _guest_call(op)
            lines += [
                f"    fn {op['rust']}({params}) -> Result<ShapeHandle, Error> {{",
                "        ensure_initialised();",
                f"        let shape = GeometryBackend::{op['rust']}(&backend(), {args})",
                "            .map_err(error_to_wit)?;",
                "        Ok(arena_insert(shape))",
                "    }",
            ]
        elif kind == "shape_list_input":
            extra = ", tolerance: f64" if op.get("tolerance") else ""
            call = "&input, tolerance" if op.get("tolerance") else "&input"
            destructure = "let (result, _lineage) =" if op.get("lineage") else "let result ="
            lines += [
                f"    fn {op['rust']}(shapes: Vec<ShapeBorrow<'_>>{extra}) -> Result<ShapeHandle, Error> {{",
                "        ensure_initialised();",
                "        let mut input = Vec::with_capacity(shapes.len());",
                "        for shape in &shapes {",
                "            input.push(arena_get(shape.get::<ShapeRecord>().id)?);",
                "        }",
                f"        {destructure} GeometryBackend::{op['rust']}(&backend(), {call})",
                "            .map_err(error_to_wit)?;",
                "        Ok(arena_insert(result))",
                "    }",
            ]
        else:
            raise SystemExit(f"unknown top-level op kind {kind!r} for {op['wit']!r}")
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_host() -> str:
    lines: list[str] = []
    for op in OPS:
        kind = op["kind"]
        params = _host_params(op)
        args = _host_call(op)
        if kind in ("top_level_loader", "constructor"):
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<Shape, ferrocad_geom::GeomError> {{",
            ]
            lines += [f"        {line}" for line in op.get("host_prelude", [])]
            lines += [
                "        Ok(self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let drops = Arc::clone(&inner.drops);",
                "            let live = inner.live.as_mut().expect(\"ensure_live made one\");",
                "            let result = live",
                "                .world",
                "                .ferrocad_geometry_backend()",
                f"                .call_{op['rust']}(&mut live.store, {args})?;",
                "            Ok(result",
                "                .map_err(CallError::Guest)",
                "                .map(|resource| keep_shape(live, token, resource, None, drops)))",
                "        })?)",
                "    }",
            ]
        elif kind == "shape_list_input":
            lineage = op.get("lineage", False)
            ret = "(Shape, Vec<Vec<Shape>>)" if lineage else "Shape"
            sig = ", tolerance: f64" if op.get("tolerance") else ""
            call = "&resources, tolerance" if op.get("tolerance") else "&resources"
            lines += [
                f"    fn {op['rust']}(&self, shapes: &[Shape]{sig}) -> Result<{ret}, ferrocad_geom::GeomError> {{",
                "        let mut accesses = Vec::with_capacity(shapes.len());",
                "        for shape in shapes {",
                "            accesses.push(shape_access(shape)?);",
                "        }",
            ]
            if lineage:
                lines += [
                    "        let groups = accesses.len();",
                    "        let shape = self.guest(move |inner| {",
                ]
            else:
                lines.append("        Ok(self.guest(move |inner| {")
            lines += [
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
                "            let live = inner.live.as_mut().expect(\"ensure_live made one\");",
                "            let (resources, temporaries) =\n                match resolve_all(live, token, generation, accesses)? {",
                "                    Ok(pair) => pair,",
                "                    Err(error) => return Ok(Err(error)),",
                "                };",
                "            let result = live",
                "                .world",
                "                .ferrocad_geometry_backend()",
                f"                .call_{op['rust']}(&mut live.store, {call});",
                "            drop_temporaries(live, temporaries);",
                "            Ok(result?",
                "                .map_err(CallError::Guest)",
                "                .map(|resource| keep_shape(live, token, resource, None, drops)))",
            ]
            if lineage:
                lines += ["        })?;", "        Ok((shape, vec![Vec::new(); groups]))", "    }"]
            else:
                lines += ["        })?)", "    }"]
        elif kind == "binary_op_result":
            lines += [
                f"    fn {op['rust']}(&self, a: &Shape, b: &Shape{params}) -> Result<OpResult, ferrocad_geom::GeomError> {{",
                "        let first = shape_access(a)?;",
                "        let second = shape_access(b)?;",
                "        let shape = self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
                "            let live = inner.live.as_mut().expect(\"ensure_live made one\");",
                "            let (a, a_temporary) =",
                "                match resolve_in_job(live, token, generation, first)? {",
                "                    Ok(pair) => pair,",
                "                    Err(error) => return Ok(Err(error)),",
                "                };",
                "            let (b, b_temporary) =",
                "                match resolve_in_job(live, token, generation, second)? {",
                "                    Ok(pair) => pair,",
                "                    Err(error) => return Ok(Err(error)),",
                "                };",
                "            let result = live",
                "                .world",
                "                .ferrocad_geometry_backend()",
                "                .shape()",
                f"                .call_{op['rust']}(&mut live.store, a, b, {args});",
                "            if a_temporary {",
                "                let _ = a.resource_drop(&mut live.store);",
                "            }",
                "            if b_temporary {",
                "                let _ = b.resource_drop(&mut live.store);",
                "            }",
                "            Ok(result?",
                "                .map_err(CallError::Guest)",
                "                .map(|resource| keep_shape(live, token, resource, None, drops)))",
                "        })?;",
                "        Ok(OpResult::new(shape, History::default()))",
                "    }",
            ]
        elif kind == "chamfer":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Result<OpResult, ferrocad_geom::GeomError> {{",
                "        let access = shape_access(shape)?;",
                "        let names: Vec<String> = edges.iter().map(|edge| edge.name.clone()).collect();",
                "        let shape = self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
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
                "                .call_chamfer(&mut live.store, resource, &names, d1, d2);",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                "            Ok(result?",
                "                .map_err(CallError::Guest)",
                "                .map(|resource| keep_shape(live, token, resource, None, drops)))",
                "        })?;",
                "        Ok(OpResult::new(shape, History::default()))",
                "    }",
            ]
        elif kind == "revolve":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Result<Shape, ferrocad_geom::GeomError> {{",
                "        let access = shape_access(shape)?;",
            ]
            lines += [f"        {line}" for line in op.get("host_prelude", [])]
            lines += [
                "        Ok(self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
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
                f"                .call_{op['rust']}(&mut live.store, resource, {args});",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                "            Ok(result?",
                "                .map_err(CallError::Guest)",
                "                .map(|resource| keep_shape(live, token, resource, None, drops)))",
                "        })?)",
                "    }",
            ]
        elif kind == "element_ref_query":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Vec<ElementRef> {{",
                "        let Ok(handle) = shape_handle(shape) else {",
                "            return Vec::new();",
                "        };",
                "        let lease = handle.lease;",
                "        let name = element.name.clone();",
                "        let kind = to_wit_element_kind(kind);",
                "        self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let live = inner.live.as_mut().expect(\"ensure_live made one\");",
                "            let resource = lookup_or_return!(live, token, generation, lease);",
                "            let result = live",
                "                .world",
                "                .ferrocad_geometry_backend()",
                "                .shape()",
                f"                .call_{op['rust']}(&mut live.store, resource, &name, kind);",
                "            Ok(result?.map_err(CallError::Guest).map(|names| {",
                "                names",
                "                    .into_iter()",
                "                    .map(|name| ElementRef {",
                "                        shape: Shape::new(HostShape::sub(&handle, &name)),",
                "                        name,",
                "                    })",
                "                    .collect()",
                "            }))",
                "        })",
                "        .unwrap_or_default()",
                "    }",
            ]
        elif kind == "continuity_query":
            lines += [
                "    fn continuity(&self, shape: &Shape, a: &ElementRef, b: &ElementRef) -> Option<Continuity> {",
                "        let access = shape_access(shape).ok()?;",
                "        let a = a.name.clone();",
                "        let b = b.name.clone();",
                "        let value: Option<WitContinuity> = self",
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
                "                    .call_continuity(&mut live.store, resource, &a, &b);",
                "                if temporary {",
                "                    let _ = resource.resource_drop(&mut live.store);",
                "                }",
                "                result",
                "            })",
                "            .ok()?;",
                "        value.map(from_wit_continuity)",
                "    }",
            ]
        elif kind == "option_query":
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
        elif kind == "option_enum":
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
        elif kind == "shape_transform":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Result<Shape, ferrocad_geom::GeomError> {{",
                "        let access = shape_access(shape)?;",
            ]
            lines += [f"        {line}" for line in op.get("host_prelude", [])]
            lines += [
                "        Ok(self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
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
                f"                .call_{op['rust']}(&mut live.store, resource, {args});"
                if args
                else f"                .call_{op['rust']}(&mut live.store, resource);",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                "            Ok(result?.map_err(CallError::Guest).map(|resource| {",
                "                keep_shape(live, token, resource, None, drops)",
                "            }))",
                "        })?)",
                "    }",
            ]
        elif kind == "option_op_shape":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape) -> Option<OpResult> {{",
                "        let access = shape_access(shape).ok()?;",
                "        self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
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
                "            Ok(result?.map_err(CallError::Guest).map(|maybe| {",
                "                maybe.map(|resource| {",
                "                    OpResult::new(",
                "                        keep_shape(live, token, resource, None, drops),",
                "                        History::default(),",
                "                    )",
                "                })",
                "            }))",
                "        })",
                "        .ok()",
                "        .flatten()",
                "    }",
            ]
        elif kind == "option_shape":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape) -> Option<Shape> {{",
                "        let access = shape_access(shape).ok()?;",
                "        self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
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
                "            Ok(result?.map_err(CallError::Guest).map(|maybe| {",
                "                maybe.map(|resource| keep_shape(live, token, resource, None, drops))",
                "            }))",
                "        })",
                "        .ok()",
                "        .flatten()",
                "    }",
            ]
        elif kind in ("shape_list", "shape_list_str"):
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Vec<Shape> {{"
            ]
            if kind == "shape_list_str":
                lines.append("        let kind = kind.to_string();")
            lines += [
                "        let Ok(access) = shape_access(shape) else {",
                "            return Vec::new();",
                "        };",
            ]
            lines += [f"        {line}" for line in op.get("host_prelude", [])]
            lines += [
                "        self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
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
                f"                .call_{op['rust']}(&mut live.store, resource, {args});"
                if args
                else f"                .call_{op['rust']}(&mut live.store, resource);",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                "            Ok(result?.map_err(CallError::Guest).map(|resources| {",
                "                resources",
                "                    .into_iter()",
                "                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))",
                "                    .collect()",
                "            }))",
                "        })",
                "        .unwrap_or_default()",
                "    }",
            ]
        elif kind == "result_shape_list":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Result<Vec<Shape>, ferrocad_geom::GeomError> {{",
                "        let access = shape_access(shape)?;",
            ]
            lines += [f"        {line}" for line in op.get("host_prelude", [])]
            lines += [
                "        Ok(self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
                "            let drops = Arc::clone(&inner.drops);",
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
                f"                .call_{op['rust']}(&mut live.store, resource, {args});"
                if args
                else f"                .call_{op['rust']}(&mut live.store, resource);",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                "            Ok(result?.map_err(CallError::Guest).map(|resources| {",
                "                resources",
                "                    .into_iter()",
                "                    .map(|resource| keep_shape(live, token, resource, None, Arc::clone(&drops)))",
                "                    .collect()",
                "            }))",
                "        })?)",
                "    }",
            ]
        elif kind == "option_vec3":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape) -> Option<Vector3> {{",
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
                "            Ok(result?.map_err(CallError::Guest).map(|value| value.map(from_wit_vec3)))",
                "        })",
                "        .ok()",
                "        .flatten()",
                "    }",
            ]
        elif kind == "option_bounds":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Option<(Vector3, Vector3)> {{",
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
                f"                .call_{op['rust']}(&mut live.store, resource, {args});",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                "            Ok(result?.map_err(CallError::Guest).map(|bounds| {",
                "                bounds.map(|WitBounds { min, max }| {",
                "                    (from_wit_vec3(min), from_wit_vec3(max))",
                "                })",
                "            }))",
                "        })",
                "        .ok()",
                "        .flatten()",
                "    }",
            ]
        elif kind == "value_result":
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape{params}) -> Result<{op['trait_ret']}, ferrocad_geom::GeomError> {{",
                "        let access = shape_access(shape)?;",
            ]
            lines += [f"        {line}" for line in op.get("host_prelude", [])]
            lines += [
                "        Ok(self.guest(move |inner| {",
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
                f"                .call_{op['rust']}(&mut live.store, resource, {args});"
                if args
                else f"                .call_{op['rust']}(&mut live.store, resource);",
                "            if temporary {",
                "                let _ = resource.resource_drop(&mut live.store);",
                "            }",
                f"            Ok(result?.map_err(CallError::Guest).map({op['host_map']}))",
                "        })?)",
                "    }",
            ]
        elif kind in ("bool_other", "dist_to_shape", "shape_other"):
            return_ty = {
                "bool_other": "bool",
                "dist_to_shape": "ShapeDistance",
                "shape_other": "Shape",
            }[kind]
            mapping = {
                "bool_other": "            Ok(result?.map_err(CallError::Guest))",
                "shape_other": (
                    "            Ok(result?.map_err(CallError::Guest).map(|resource| "
                    "keep_shape(live, token, resource, None, drops)))"
                ),
                "dist_to_shape": (
                    "            Ok(result?.map_err(CallError::Guest).map(|distance| ShapeDistance {"
                ),
            }[kind]
            lines += [
                f"    fn {op['rust']}(&self, shape: &Shape, other: &Shape) -> Result<{return_ty}, ferrocad_geom::GeomError> {{",
                "        let first = shape_access(shape)?;",
                "        let second = shape_access(other)?;",
                "        Ok(self.guest(move |inner| {",
                "            let token = inner.token;",
                "            let generation = inner.generation;",
            ]
            if kind == "shape_other":
                lines.append("            let drops = Arc::clone(&inner.drops);")
            lines += [
                "            let live = inner.live.as_mut().expect(\"ensure_live made one\");",
                "            let (a, a_temporary) =",
                "                match resolve_in_job(live, token, generation, first)? {",
                "                    Ok(pair) => pair,",
                "                    Err(error) => return Ok(Err(error)),",
                "                };",
                "            let (b, b_temporary) =",
                "                match resolve_in_job(live, token, generation, second)? {",
                "                    Ok(pair) => pair,",
                "                    Err(error) => return Ok(Err(error)),",
                "                };",
                "            let result = live",
                "                .world",
                "                .ferrocad_geometry_backend()",
                "                .shape()",
                f"                .call_{op['rust']}(&mut live.store, a, b);",
                "            if a_temporary {",
                "                let _ = a.resource_drop(&mut live.store);",
                "            }",
                "            if b_temporary {",
                "                let _ = b.resource_drop(&mut live.store);",
                "            }",
                mapping,
            ]
            if kind == "dist_to_shape":
                lines += [
                    "                distance: distance.distance,",
                    "                first: from_wit_vec3(distance.first),",
                    "                second: from_wit_vec3(distance.second),",
                    "            }))",
                ]
            lines += [
                "        })?)",
                "    }",
            ]
        else:
            raise SystemExit(f"unknown op kind {kind!r} for {op['wit']!r}")
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_fixture() -> str:
    lines: list[str] = []
    for op in _resource_ops():
        kind = op["kind"]
        params = _fixture_params(op)
        if kind == "binary_op_result":
            lines += [
                f"    fn {op['rust']}(&self, _other: ShapeBorrow<'_>{params}) -> Result<ShapeHandle, Error> {{",
                "        Ok(new_shape(0))",
                "    }",
            ]
        elif kind in ("chamfer", "revolve"):
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<ShapeHandle, Error> {{",
                "        Ok(new_shape(0))",
                "    }",
            ]
        elif kind == "element_ref_query":
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<Vec<String>, Error> {{",
                "        Ok(Vec::new())",
                "    }",
            ]
        elif kind == "continuity_query":
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Option<Continuity> {{",
                "        None",
                "    }",
            ]
        elif kind == "option_query":
            lines += [
                f"    fn {op['rust']}(&self) -> Result<Option<{op['guest_ret']}>, Error> {{",
                "        Ok(None)",
                "    }",
            ]
        elif kind == "option_enum":
            enum = ENUMS[op["enum"]]
            lines += [
                f"    fn {op['rust']}(&self) -> Option<{enum['rust']}> {{",
                "        None",
                "    }",
            ]
        elif kind == "shape_transform":
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<ShapeHandle, Error> {{",
                "        Ok(new_shape(0))",
                "    }",
            ]
        elif kind in ("option_shape", "option_op_shape", "option_vec3", "option_bounds"):
            ret = {
                "option_shape": "Option<ShapeHandle>",
                "option_op_shape": "Option<ShapeHandle>",
                "option_vec3": "Option<Vec3>",
                "option_bounds": "Option<Bounds>",
            }[kind]
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<{ret}, Error> {{",
                "        Ok(None)",
                "    }",
            ]
        elif kind in ("shape_list", "shape_list_str", "result_shape_list"):
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<Vec<ShapeHandle>, Error> {{",
                "        Ok(Vec::new())",
                "    }",
            ]
        elif kind == "value_result":
            lines += [
                f"    fn {op['rust']}(&self{params}) -> Result<{op['guest_ret']}, Error> {{",
                f"        Ok({op['fixture_expr']})",
                "    }",
            ]
        elif kind == "bool_other":
            lines += [
                f"    fn {op['rust']}(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {{",
                "        let _ = other;",
                "        Ok(false)",
                "    }",
            ]
        elif kind == "dist_to_shape":
            lines += [
                "    fn dist_to_shape(&self, other: ShapeBorrow<'_>) -> Result<ShapeDistance, Error> {",
                "        let _ = other;",
                "        Ok(ShapeDistance {",
                "            distance: 0.0,",
                "            first: Vec3 { x: 0.0, y: 0.0, z: 0.0 },",
                "            second: Vec3 { x: 0.0, y: 0.0, z: 0.0 },",
                "        })",
                "    }",
            ]
        elif kind == "shape_other":
            lines += [
                f"    fn {op['rust']}(&self, other: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {{",
                "        let _ = other;",
                "        Ok(new_shape(0))",
                "    }",
            ]
        else:
            raise SystemExit(f"unknown op kind {kind!r} for {op['wit']!r}")
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_fixture_component() -> str:
    lines: list[str] = []
    for op in _top_ops():
        kind = op["kind"]
        if kind in ("top_level_loader", "constructor"):
            params = _fixture_params(op).lstrip(", ")
            lines += [
                f"    fn {op['rust']}({params}) -> Result<ShapeHandle, Error> {{",
                "        Ok(new_shape(0))",
                "    }",
            ]
        elif kind == "shape_list_input":
            extra = ", _tolerance: f64" if op.get("tolerance") else ""
            lines += [
                f"    fn {op['rust']}(_shapes: Vec<ShapeBorrow<'_>>{extra}) -> Result<ShapeHandle, Error> {{",
                "        Ok(new_shape(0))",
                "    }",
            ]
        else:
            raise SystemExit(f"unknown top-level op kind {kind!r} for {op['wit']!r}")
        lines.append("")
    while lines and lines[-1] == "":
        lines.pop()
    return "\n".join(lines) + "\n"


def render_baseline() -> str:
    return "".join(f'    "{op["check"]}",\n' for op in OPS if op.get("check"))


WIT = "crates/ferrocad_geom_wit/wit/geometry.wit"
# The host crate publishes on its own: a proc macro cannot reach a sibling
# crate's directory once the crate is in the registry, so it carries a copy of
# the contract. The generator mirrors the canonical file here so they cannot
# drift.
MIRROR = "crates/ferrocad_geom_wasm_host/wit/geometry.wit"
GUEST = "crates/ferrocad_occt_wasm/src/geometry_wit.rs"
HOST = "crates/ferrocad_geom_wasm_host/src/geometry.rs"
FIXTURE = "crates/ferrocad_geom_wasm_host/fixtures/geometry/guest/src/lib.rs"
BASELINE = "crates/ferrocad_occt_wasm_host_wit/tests/geometry.rs"

REGIONS = [
    (WIT, "wit-types", render_wit_types),
    (WIT, "wit-use", render_wit_use),
    (WIT, "wit-backend", render_wit_backend),
    (WIT, "wit-backend-top", render_wit_backend_top),
    (GUEST, "guest-shape", render_guest),
    (GUEST, "guest-component", render_guest_component),
    (HOST, "host-shape", render_host),
    (FIXTURE, "fixture-shape", render_fixture),
    (FIXTURE, "fixture-component", render_fixture_component),
    (BASELINE, "wit-baseline", render_baseline),
]

MARKER = "tools/gen_geometry_wit.py"


def _generated_names(region: str) -> tuple[str | None, set[str]]:
    """The item kind and names a region is allowed to contain."""
    if region in ("guest-shape", "fixture-shape"):
        return "fn", {op["rust"] for op in _resource_ops()}
    if region in ("guest-component", "fixture-component"):
        return "fn", {op["rust"] for op in _top_ops()}
    if region == "host-shape":
        return "fn", {op["rust"] for op in OPS}
    if region == "wit-backend":
        return "witfunc", {op["wit"] for op in _resource_ops()}
    if region == "wit-backend-top":
        return "witfunc", {op["wit"] for op in _top_ops()}
    if region == "wit-types":
        return "type", set(RECORDS) | set(ENUMS)
    if region == "wit-baseline":
        return "string", {op["check"] for op in OPS}
    if region == "wit-use":
        return "use", set(BASE_USE) | set(RECORDS) | set(ENUMS)
    return None, set()


def _unexpected(region: str, body: str) -> set[str]:
    """Names present in an existing region that the generator does not produce.

    A non-empty result means someone else edited the block (or its op table row
    was hand-written); writing would delete that work, so we refuse unless
    `--force` is passed.
    """
    kind, allowed = _generated_names(region)
    if kind == "fn":
        found = set(re.findall(r"\bfn\s+([A-Za-z0-9_]+)\s*\(", body))
    elif kind == "witfunc":
        found = set(re.findall(r"^\s*([a-z][a-z0-9-]*)\s*:\s*func", body, re.M))
    elif kind == "type":
        found = set(re.findall(r"^\s*(?:record|enum)\s+([a-z][a-z0-9-]*)", body, re.M))
    elif kind == "string":
        found = set(re.findall(r'"([A-Za-z0-9_]+)"', body))
    elif kind == "use":
        found = set(re.findall(r"^\s*([a-z][a-z0-9-]*),\s*$", body, re.M))
    else:
        found = set()
    return found - allowed


def _pattern(region: str) -> re.Pattern[str]:
    tag = re.escape(f" {region} ({MARKER})")
    return re.compile(
        r"(?P<begin>[ \t]*// BEGIN GENERATED:" + tag + r"\n)"
        r"(?P<body>.*?)"
        r"(?P<end>[ \t]*// END GENERATED:" + re.escape(f" {region}") + r"\n)",
        re.S,
    )


def _format(rel_path: str, text: str) -> str:
    """Run rustfmt over a rendered Rust file so `--check` and `fmt --check` agree.

    The op renderers aim for readable output, not rustfmt's exact line
    breaking; formatting the whole file once, here, keeps the generator the
    single source of truth without tuning every renderer. Non-Rust files (WIT)
    pass through unchanged.
    """
    if not rel_path.endswith(".rs"):
        return text
    with tempfile.NamedTemporaryFile("w", suffix=".rs", delete=False) as handle:
        handle.write(text)
        name = handle.name
    try:
        result = subprocess.run(
            ["rustfmt", "--edition", "2024", name],
            capture_output=True,
            text=True,
        )
        if result.returncode != 0:
            sys.exit(f"rustfmt failed for {rel_path}:\n{result.stderr}")
        return pathlib.Path(name).read_text()
    finally:
        pathlib.Path(name).unlink(missing_ok=True)


def main(argv: list[str]) -> int:
    check = "--check" in argv
    force = "--force" in argv
    root = pathlib.Path(__file__).resolve().parent.parent

    stale: list[str] = []
    drift: list[str] = []
    pending: dict[str, str] = {}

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
            unexpected = _unexpected(region, match.group("body"))
            if unexpected and not force:
                drift.append(f"{rel_path} [{region}]: {', '.join(sorted(unexpected))}")
                continue
            text = (
                text[: match.start()]
                + match.group("begin")
                + renderer()
                + match.group("end")
                + text[match.end() :]
            )
        text = _format(rel_path, text)
        if text != original:
            stale.append(rel_path)
            pending[rel_path] = text

    # Mirror the canonical WIT into the published host crate (see `MIRROR`).
    canonical = pending.get(WIT)
    if canonical is None:
        canonical = (root / WIT).read_text()
    mirror = root / MIRROR
    if not mirror.exists() or mirror.read_text() != canonical:
        stale.append(MIRROR)
        pending[MIRROR] = canonical

    if check:
        if drift:
            print("blocks contain items the generator does not produce:")
            for line in drift:
                print(f"  {line}")
        for rel_path in stale:
            print(f"stale generated block: {rel_path}")
        if drift or stale:
            print("run: python3 tools/gen_geometry_wit.py  (or reconcile the block first)")
            return 1
        print(f"geometry generated blocks are current ({len(OPS)} ops)")
        return 0

    if drift:
        print("refusing to overwrite blocks that contain items the generator does not produce:")
        for line in drift:
            print(f"  {line}")
        print("another author likely owns those ops; reconcile first, or pass --force to overwrite")
        return 1

    for rel_path, text in pending.items():
        (root / rel_path).write_text(text)
        print(f"updated {rel_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
