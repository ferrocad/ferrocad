//! The browser's WIT geometry lane, on the main thread.
//!
//! The `ferrocad:geometry` component is transpiled by jco into a synchronous ES
//! module; the page installs it as `globalThis.__ferrocadWit` (see
//! `www/kernel-wit/wit-bridge.js`) and this backend calls it through wasm-bindgen.
//! The component's exports are synchronous, so no worker or `SharedArrayBuffer`
//! hop is needed — and the shell already runs geometry on the main thread, so a
//! worker would block on a spin with no UI benefit.
//!
//! Only the ops the WIT world wires are overridden; every other method keeps the
//! trait's `UnsupportedOperation` default, exactly as the desktop
//! `WasmGeometryHost` does. The wired surface is the whole 129-check shared
//! suite, so the browser and desktop WIT doorways now agree on coverage.
#![cfg(target_family = "wasm")]

use std::sync::Arc;

use ferrocad_geom::{
    Capabilities, Continuity, ElementKind, ElementRef, GeomError, GeometryBackend, History,
    MassProperties, OpResult, PrincipalProperties, Shape, ShapeDistance, Tessellation,
    TessellationOptions, ToleranceKind, decode_tessellation,
};
use ferrocad_types::{Matrix4, Placement, Vector3};
use wasm_bindgen::prelude::*;

/// The page-installed bridge (`www/kernel-wit/wit-bridge.js`).
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = capabilities, catch)]
    fn js_capabilities() -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeBox, catch)]
    fn js_make_box(dx: f64, dy: f64, dz: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeSphere, catch)]
    fn js_make_sphere(radius: f64, center: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeCylinder, catch)]
    fn js_make_cylinder(
        radius: f64,
        height: f64,
        base: &str,
        direction: &str,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeCone, catch)]
    fn js_make_cone(
        radius1: f64,
        radius2: f64,
        height: f64,
        base: &str,
        direction: &str,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeVertex, catch)]
    fn js_make_vertex(point: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = loadShape, catch)]
    fn js_load_shape(bytes: js_sys::Uint8Array) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = drop, catch)]
    fn js_drop(id: i32) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = elements, catch)]
    fn js_elements(id: i32, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = resolve, catch)]
    fn js_resolve(id: i32, name: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = subShapes, catch)]
    fn js_sub_shapes(id: i32, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isDegenerate, catch)]
    fn js_is_degenerate(id: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fillet, catch)]
    fn js_fillet(id: i32, edges: &str, radius: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fuse, catch)]
    fn js_fuse(id: i32, other: i32, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = cut, catch)]
    fn js_cut(id: i32, other: i32, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = place, catch)]
    fn js_place(id: i32, placement: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = moved, catch)]
    fn js_moved(id: i32, placement: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = transformGeometry, catch)]
    fn js_transform_geometry(id: i32, matrix: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = bounds, catch)]
    fn js_bounds(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = massProperties, catch)]
    fn js_mass_properties(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = shapeTolerance, catch)]
    fn js_shape_tolerance(id: i32) -> Result<f64, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = shapeHash, catch)]
    fn js_shape_hash(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isValid, catch)]
    fn js_is_valid(id: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = elementKind, catch)]
    fn js_element_kind(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = countSubShapes, catch)]
    fn js_count_sub_shapes(id: i32, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = staticMoments, catch)]
    fn js_static_moments(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = inertiaMatrix, catch)]
    fn js_inertia_matrix(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = principalProperties, catch)]
    fn js_principal_properties(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = shapeType, catch)]
    fn js_shape_type(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = orientation, catch)]
    fn js_orientation(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = tessellateBinary, catch)]
    fn js_tessellate_binary(id: i32, options: &str) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = saveShape, catch)]
    fn js_save_shape(id: i32) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = relocate, catch)]
    fn js_relocate(id: i32, placement: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = transform, catch)]
    fn js_transform(id: i32, matrix: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = generalTransform, catch)]
    fn js_general_transform(id: i32, matrix: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = sew, catch)]
    fn js_sew(id: i32, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = reversed, catch)]
    fn js_reversed(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeFirstVertex, catch)]
    fn js_edge_first_vertex(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeLastVertex, catch)]
    fn js_edge_last_vertex(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = children, catch)]
    fn js_children(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = subShapesOfType, catch)]
    fn js_sub_shapes_of_type(id: i32, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = outerWire, catch)]
    fn js_outer_wire(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = clean, catch)]
    fn js_clean(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = refine, catch)]
    fn js_refine(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = vertexPoint, catch)]
    fn js_vertex_point(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = lineDirection, catch)]
    fn js_line_direction(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = planarNormal, catch)]
    fn js_planar_normal(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = optimalBounds, catch)]
    fn js_optimal_bounds(
        id: i32,
        use_triangulation: bool,
        use_tolerance: bool,
    ) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeParameterRange, catch)]
    fn js_edge_parameter_range(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceParameterRange, catch)]
    fn js_face_parameter_range(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = surfaceBounds, catch)]
    fn js_surface_bounds(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = surfacePeriodicity, catch)]
    fn js_surface_periodicity(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceIsPartOfDomain, catch)]
    fn js_face_is_part_of_domain(id: i32, u: f64, v: f64) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeValueAt, catch)]
    fn js_edge_value_at(id: i32, t: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeDerivativeAt, catch)]
    fn js_edge_derivative_at(id: i32, t: f64, order: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeCurvatureAt, catch)]
    fn js_edge_curvature_at(id: i32, t: f64) -> Result<f64, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeParameterByLength, catch)]
    fn js_edge_parameter_by_length(id: i32, length: f64, tolerance: f64) -> Result<f64, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeDiscretize, catch)]
    fn js_edge_discretize(
        id: i32,
        mode: i32,
        value: f64,
        curvature: f64,
        minimum: i32,
        first: f64,
        last: f64,
    ) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceValueAt, catch)]
    fn js_face_value_at(id: i32, u: f64, v: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceCurvatureAt, catch)]
    fn js_face_curvature_at(id: i32, u: f64, v: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceDerivativeAt, catch)]
    fn js_face_derivative_at(id: i32, u: f64, v: f64, order: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceUvNodes, catch)]
    fn js_face_uv_nodes(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = surfaceNormal, catch)]
    fn js_surface_normal(id: i32, u: f64, v: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = surfaceParameter, catch)]
    fn js_surface_parameter(id: i32, point: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = surfaceCurvature, catch)]
    fn js_surface_curvature(id: i32, u: f64, v: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = globalTolerance, catch)]
    fn js_global_tolerance(id: i32, mode: i32) -> Result<f64, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isClosed, catch)]
    fn js_is_closed(id: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isEqual, catch)]
    fn js_is_equal(a: i32, b: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isPartner, catch)]
    fn js_is_partner(a: i32, b: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = distToShape, catch)]
    fn js_dist_to_shape(a: i32, b: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = toNurbs, catch)]
    fn js_to_nurbs(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = complement, catch)]
    fn js_complement(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = shellFreeEdges, catch)]
    fn js_shell_free_edges(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceValidate, catch)]
    fn js_face_validate(id: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fixShape, catch)]
    fn js_fix_shape(
        id: i32,
        precision: f64,
        min_tolerance: f64,
        max_tolerance: f64,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = connectEdgesToWires, catch)]
    fn js_connect_edges_to_wires(id: i32, shared: bool, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = splitEdge, catch)]
    fn js_split_edge(id: i32, parameters: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = withOrientation, catch)]
    fn js_with_orientation(id: i32, orientation: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = section, catch)]
    fn js_section(a: i32, b: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = slice, catch)]
    fn js_slice(id: i32, direction: &str, distance: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isSeam, catch)]
    fn js_is_seam(edge: i32, face: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isInside, catch)]
    fn js_is_inside(
        id: i32,
        point: &str,
        tolerance: f64,
        check_face: bool,
    ) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceNormalAt, catch)]
    fn js_face_normal_at(id: i32, u: f64, v: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = brepString, catch)]
    fn js_brep_string(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = dumpString, catch)]
    fn js_dump_string(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = brepBinary, catch)]
    fn js_brep_binary(id: i32) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = stepBytes, catch)]
    fn js_step_bytes(id: i32) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = igesBytes, catch)]
    fn js_iges_bytes(id: i32) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = stlBytes, catch)]
    fn js_stl_bytes(id: i32, deflection: f64) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = toleranceIn, catch)]
    fn js_tolerance_in(id: i32, minimum: f64, maximum: f64, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = toleranceOver, catch)]
    fn js_tolerance_over(id: i32, value: f64, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = childShapesOfType, catch)]
    fn js_child_shapes_of_type(id: i32, kind: &str, avoid: Option<&str>)
    -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = common, catch)]
    fn js_common(id: i32, other: i32, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = chamfer, catch)]
    fn js_chamfer(id: i32, edges: &str, d1: f64, d2: Option<f64>) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = revolve, catch)]
    fn js_revolve(id: i32, center: &str, axis: &str, angle: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = ancestors, catch)]
    fn js_ancestors(id: i32, element: &str, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = continuity, catch)]
    fn js_continuity(id: i32, a: &str, b: &str) -> Result<Option<String>, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = generalFuse, catch)]
    fn js_general_fuse(shapes: &str, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeCompound, catch)]
    fn js_make_compound(shapes: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fromStepBytes, catch)]
    fn js_from_step_bytes(bytes: js_sys::Uint8Array) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fromBrepString, catch)]
    fn js_from_brep_string(brep: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fromBrepBinary, catch)]
    fn js_from_brep_binary(bytes: js_sys::Uint8Array) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeWire, catch)]
    fn js_make_wire(shapes: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeFace, catch)]
    fn js_make_face(shapes: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeShell, catch)]
    fn js_make_shell(shapes: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeFilledFace, catch)]
    fn js_make_filled_face(shapes: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeSolid, catch)]
    fn js_make_solid(shell: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeLoft, catch)]
    fn js_make_loft(wires: &str, solid: bool) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeRuledSurface, catch)]
    fn js_make_ruled_surface(first: i32, second: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makePipe, catch)]
    fn js_make_pipe(spine: i32, profile: i32, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeBsplineEdge, catch)]
    fn js_make_bspline_edge(points: &str, periodic: bool) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeBsplinePoles, catch)]
    fn js_make_bspline_poles(poles: &str, degree: i32, periodic: bool) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = bsplineSurfaceFace, catch)]
    fn js_bspline_surface_face(rows: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeShapeFromMesh, catch)]
    fn js_make_shape_from_mesh(
        points: &str,
        facets: &str,
        tolerance: f64,
        sew: bool,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeHelix, catch)]
    fn js_make_helix(
        pitch: f64,
        height: f64,
        radius: f64,
        angle: f64,
        left: bool,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeThread, catch)]
    fn js_make_thread(pitch: f64, depth: f64, height: f64, radius: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeEdge, catch)]
    fn js_make_edge(curve: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeFaceOnSurface, catch)]
    fn js_make_face_on_surface(surface: &str, wires: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeFaceOnBand, catch)]
    fn js_make_face_on_band(
        surface: &str,
        u1: f64,
        u2: f64,
        v1: f64,
        v2: f64,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = bsplineSurfaceInterpolate, catch)]
    fn js_bspline_surface_interpolate(rows: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = bsplineEditCurve, catch)]
    fn js_bspline_edit_curve(curve: &str, edit: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeWires, catch)]
    fn js_make_wires(id: i32, op: &str, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = removeInternalWires, catch)]
    fn js_remove_internal_wires(id: i32, minimum_area: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = reflectLines, catch)]
    fn js_reflect_lines(
        id: i32,
        view: &str,
        position: &str,
        up: &str,
        edge_type: &str,
        visible: bool,
        on_shape: bool,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = filletVariable, catch)]
    fn js_fillet_variable(id: i32, edges: &str, starts: &str, ends: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = extrude, catch)]
    fn js_extrude(id: i32, vector: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = curveOf, catch)]
    fn js_curve_of(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = surfaceType, catch)]
    fn js_surface_type(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = surfaceData, catch)]
    fn js_surface_data(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = faceCurveOnSurface, catch)]
    fn js_face_curve_on_surface(id: i32, edge: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeThickness, catch)]
    fn js_make_thickness(
        id: i32,
        closing_faces: &str,
        thickness: f64,
        tolerance: f64,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeOffset, catch)]
    fn js_make_offset(id: i32, distance: f64, join: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = addWireToFace, catch)]
    fn js_add_wire_to_face(id: i32, wire: i32) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = defeature, catch)]
    fn js_defeature(id: i32, faces: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = project, catch)]
    fn js_project(id: i32, tools: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = projectShape, catch)]
    fn js_project_shape(
        id: i32,
        tool: i32,
        direction: &str,
        parallel: bool,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeEvolved, catch)]
    fn js_make_evolved(
        id: i32,
        profile: i32,
        join: i32,
        axe_profile: bool,
        solid: bool,
        profile_on_spine: bool,
        tolerance: f64,
    ) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fixTolerance, catch)]
    fn js_fix_tolerance(id: i32, value: f64, kind: &str) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = limitTolerance, catch)]
    fn js_limit_tolerance(id: i32, tmin: f64, tmax: f64, kind: &str) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = edgeCenterOfCurvatureAt, catch)]
    fn js_edge_center_of_curvature_at(id: i32, t: f64) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeCompSolid, catch)]
    fn js_make_comp_solid(solids: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeShellFromWires, catch)]
    fn js_make_shell_from_wires(wires: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeFaces, catch)]
    fn js_make_faces(wires: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fromIgesBytes, catch)]
    fn js_from_iges_bytes(bytes: js_sys::Uint8Array) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = nullShape, catch)]
    fn js_null_shape() -> Result<i32, JsValue>;
}

/// The browser's WIT kernel, behind the shared `GeometryBackend` seam.
pub struct WitBridgeBackend {
    capabilities: Capabilities,
}

impl WitBridgeBackend {
    /// Attach to the page's bridge. Fails (so the caller falls back to linked
    /// OCCT) when the page did not install one.
    pub fn new() -> Result<Self, String> {
        if !installed() {
            return Err("the WIT bridge is not installed (globalThis.__ferrocadWit)".to_string());
        }
        let ops = js_capabilities().map_err(describe)?;
        Ok(Self {
            capabilities: decode_capabilities(&ops),
        })
    }
}

fn installed() -> bool {
    js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("__ferrocadWit"))
        .map(|value| !value.is_undefined() && !value.is_null())
        .unwrap_or(false)
}

/// The guest payload behind a `ferrocad_geom::Shape`.
#[derive(Clone)]
struct BrowserShape {
    id: i32,
    /// Released when the last clone of the handle goes away.
    _guard: Arc<DropGuard>,
}

struct DropGuard(i32);

impl Drop for DropGuard {
    fn drop(&mut self) {
        let _ = js_drop(self.0);
    }
}

fn make_shape(id: i32) -> Shape {
    Shape::new(BrowserShape {
        id,
        _guard: Arc::new(DropGuard(id)),
    })
}

fn shape_id(shape: &Shape) -> Result<i32, GeomError> {
    shape
        .downcast_ref::<BrowserShape>()
        .map(|shape| shape.id)
        .ok_or_else(|| fail("foreign shape handle"))
}

#[derive(Debug)]
struct BridgeError(String);

impl std::fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for BridgeError {}

fn fail(message: impl Into<String>) -> GeomError {
    Box::new(BridgeError(message.into()))
}

fn describe(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

fn bridge(error: JsValue) -> GeomError {
    fail(describe(error))
}

fn num(value: &serde_json::Value, key: &str) -> f64 {
    value
        .get(key)
        .and_then(|value| value.as_f64())
        .unwrap_or(0.0)
}

fn vec3(value: &serde_json::Value) -> Vector3 {
    Vector3::new(num(value, "x"), num(value, "y"), num(value, "z"))
}

fn placement_json(placement: &Placement) -> String {
    let raw_axis = placement
        .rotation
        .raw_axis
        .map(|axis| serde_json::json!({ "x": axis.x, "y": axis.y, "z": axis.z }));
    serde_json::json!({
        "base": {
            "x": placement.base.x,
            "y": placement.base.y,
            "z": placement.base.z,
        },
        "rotation": {
            "q": placement.rotation.q,
            "rawAxis": raw_axis,
        },
    })
    .to_string()
}

fn options_json(options: &TessellationOptions) -> String {
    serde_json::json!({
        "linear": options.linear_deflection,
        "angular": options.angular_deflection,
        "relative": options.relative,
    })
    .to_string()
}

fn floats(value: &serde_json::Value) -> Option<Vec<f64>> {
    Some(
        value
            .as_array()?
            .iter()
            .filter_map(|v| v.as_f64())
            .collect(),
    )
}

static JSON_NULL: serde_json::Value = serde_json::Value::Null;

fn field<'a>(value: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
    value.get(key).unwrap_or(&JSON_NULL)
}

fn int_of(value: &serde_json::Value, key: &str) -> i32 {
    value.get(key).and_then(|v| v.as_i64()).unwrap_or(0) as i32
}

fn bool_of(value: &serde_json::Value, key: &str) -> bool {
    value.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn ints(value: &serde_json::Value) -> Option<Vec<i32>> {
    Some(
        value
            .as_array()?
            .iter()
            .map(|v| v.as_i64().unwrap_or(0) as i32)
            .collect(),
    )
}

fn vec3s(value: &serde_json::Value) -> Vec<Vector3> {
    value
        .as_array()
        .map(|values| values.iter().map(vec3).collect())
        .unwrap_or_default()
}

fn vec3_value(value: Vector3) -> serde_json::Value {
    serde_json::json!({ "x": value.x, "y": value.y, "z": value.z })
}

fn vec3_values(values: &[Vector3]) -> serde_json::Value {
    serde_json::Value::Array(values.iter().map(|value| vec3_value(*value)).collect())
}

fn ids_json(ids: &[i32]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string())
}

/// The bridge ids of a list of browser shapes, for the JSON-array parameters.
fn ids_of(shapes: &[Shape]) -> Result<String, GeomError> {
    let ids: Vec<i32> = shapes.iter().map(shape_id).collect::<Result<_, _>>()?;
    Ok(ids_json(&ids))
}

fn points_json(points: &[Vector3]) -> String {
    vec3_values(points).to_string()
}

fn rows_json(rows: &[Vec<Vector3>]) -> String {
    let rows: Vec<serde_json::Value> = rows.iter().map(|row| vec3_values(row)).collect();
    serde_json::Value::Array(rows).to_string()
}

fn facets_json(facets: &[[usize; 3]]) -> String {
    let facets: Vec<serde_json::Value> = facets
        .iter()
        .map(|[a, b, c]| serde_json::json!({ "a": *a as u32, "b": *b as u32, "c": *c as u32 }))
        .collect();
    serde_json::Value::Array(facets).to_string()
}

fn floats_json(values: &[f64]) -> String {
    serde_json::to_string(values).unwrap_or_else(|_| "[]".to_string())
}

fn curve_bridge(error: ferrocad_curves::CurveError) -> GeomError {
    fail(format!("invalid curve: {error:?}"))
}

fn circle_value(circle: &ferrocad_curves::Circle) -> serde_json::Value {
    serde_json::json!({
        "center": vec3_value(circle.center()),
        "normal": vec3_value(circle.normal()),
        "xAxis": vec3_value(circle.x_axis()),
        "radius": circle.radius(),
    })
}

fn ellipse_value(ellipse: &ferrocad_curves::Ellipse) -> serde_json::Value {
    serde_json::json!({
        "center": vec3_value(ellipse.center()),
        "normal": vec3_value(ellipse.normal()),
        "xAxis": vec3_value(ellipse.x_axis()),
        "majorRadius": ellipse.major_radius(),
        "minorRadius": ellipse.minor_radius(),
    })
}

fn hyperbola_value(hyperbola: &ferrocad_curves::Hyperbola) -> serde_json::Value {
    serde_json::json!({
        "center": vec3_value(hyperbola.center()),
        "normal": vec3_value(hyperbola.normal()),
        "xAxis": vec3_value(hyperbola.x_axis()),
        "majorRadius": hyperbola.major_radius(),
        "minorRadius": hyperbola.minor_radius(),
    })
}

fn parabola_value(parabola: &ferrocad_curves::Parabola) -> serde_json::Value {
    serde_json::json!({
        "vertex": vec3_value(parabola.vertex()),
        "normal": vec3_value(parabola.normal()),
        "xAxis": vec3_value(parabola.x_axis()),
        "focal": parabola.focal(),
    })
}

fn nurbs_value(curve: &ferrocad_curves::NurbsCurve) -> serde_json::Value {
    serde_json::json!({
        "degree": curve.degree(),
        "knots": curve.knots(),
        "mults": curve.mults(),
        "poles": vec3_values(curve.poles()),
        "weights": curve.weights(),
        "periodic": curve.is_periodic(),
    })
}

fn edge_curve_to_json(curve: &ferrocad_curves::EdgeCurve) -> Result<String, GeomError> {
    use ferrocad_curves::EdgeCurve as R;
    let value = match curve {
        R::Line(line) => serde_json::json!({
            "tag": "line",
            "val": { "origin": vec3_value(line.origin()), "direction": vec3_value(line.direction()) },
        }),
        R::LineSegment(segment) => serde_json::json!({
            "tag": "line-segment",
            "val": { "start": vec3_value(segment.start()), "end": vec3_value(segment.end()) },
        }),
        R::Circle(circle) => {
            serde_json::json!({ "tag": "circle", "val": circle_value(circle) })
        }
        R::Arc(arc) => serde_json::json!({
            "tag": "arc",
            "val": { "circle": circle_value(&arc.circle()), "first": arc.first(), "last": arc.last() },
        }),
        R::Ellipse(ellipse) => {
            serde_json::json!({ "tag": "ellipse", "val": ellipse_value(ellipse) })
        }
        R::EllipticalArc(arc) => serde_json::json!({
            "tag": "elliptical-arc",
            "val": { "ellipse": ellipse_value(&arc.ellipse()), "first": arc.first(), "last": arc.last() },
        }),
        R::Hyperbola(hyperbola) => {
            serde_json::json!({ "tag": "hyperbola", "val": hyperbola_value(hyperbola) })
        }
        R::ArcOfHyperbola(arc) => serde_json::json!({
            "tag": "arc-of-hyperbola",
            "val": { "hyperbola": hyperbola_value(&arc.hyperbola()), "first": arc.first(), "last": arc.last() },
        }),
        R::Parabola(parabola) => {
            serde_json::json!({ "tag": "parabola", "val": parabola_value(parabola) })
        }
        R::ArcOfParabola(arc) => serde_json::json!({
            "tag": "arc-of-parabola",
            "val": { "parabola": parabola_value(&arc.parabola()), "first": arc.first(), "last": arc.last() },
        }),
        R::BezierCurve(bezier) => serde_json::json!({
            "tag": "bezier",
            "val": {
                "poles": vec3_values(bezier.poles()),
                "weights": bezier.weights(),
                "first": bezier.first(),
                "last": bezier.last(),
            },
        }),
        R::BSplineCurve(nurbs) => {
            serde_json::json!({ "tag": "bspline", "val": nurbs_value(nurbs) })
        }
        R::OffsetCurve(_) => return Err(fail("offset curve is not bridged")),
    };
    Ok(value.to_string())
}

fn nurbs_from_json(value: &serde_json::Value) -> Result<ferrocad_curves::NurbsCurve, GeomError> {
    let knots = floats(field(value, "knots")).unwrap_or_default();
    let mults = ints(field(value, "mults")).unwrap_or_default();
    let poles = vec3s(field(value, "poles"));
    let weights = floats(field(value, "weights")).unwrap_or_default();
    let degree = int_of(value, "degree");
    if bool_of(value, "periodic") {
        ferrocad_curves::NurbsCurve::new_periodic(degree, knots, mults, poles, weights)
            .map_err(curve_bridge)
    } else {
        ferrocad_curves::NurbsCurve::new(degree, knots, mults, poles, weights).map_err(curve_bridge)
    }
}

fn circle_from_json(value: &serde_json::Value) -> Result<ferrocad_curves::Circle, GeomError> {
    ferrocad_curves::Circle::with_axis(
        vec3(field(value, "center")),
        vec3(field(value, "normal")),
        vec3(field(value, "xAxis")),
        num(value, "radius"),
    )
    .map_err(curve_bridge)
}

fn ellipse_from_json(value: &serde_json::Value) -> Result<ferrocad_curves::Ellipse, GeomError> {
    ferrocad_curves::Ellipse::with_axis(
        vec3(field(value, "center")),
        vec3(field(value, "normal")),
        vec3(field(value, "xAxis")),
        num(value, "majorRadius"),
        num(value, "minorRadius"),
    )
    .map_err(curve_bridge)
}

fn hyperbola_from_json(value: &serde_json::Value) -> Result<ferrocad_curves::Hyperbola, GeomError> {
    ferrocad_curves::Hyperbola::with_axis(
        vec3(field(value, "center")),
        vec3(field(value, "normal")),
        vec3(field(value, "xAxis")),
        num(value, "majorRadius"),
        num(value, "minorRadius"),
    )
    .map_err(curve_bridge)
}

fn parabola_from_json(value: &serde_json::Value) -> Result<ferrocad_curves::Parabola, GeomError> {
    ferrocad_curves::Parabola::with_axis(
        vec3(field(value, "vertex")),
        vec3(field(value, "normal")),
        vec3(field(value, "xAxis")),
        num(value, "focal"),
    )
    .map_err(curve_bridge)
}

fn edge_curve_from_json(json: &str) -> Result<ferrocad_curves::EdgeCurve, GeomError> {
    use ferrocad_curves::{
        Arc, ArcOfHyperbola, ArcOfParabola, BezierCurve, EdgeCurve, EllipticalArc, Line,
        LineSegment,
    };
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| fail(e.to_string()))?;
    let tag = value.get("tag").and_then(|v| v.as_str()).unwrap_or("");
    let val = field(&value, "val");
    let curve = match tag {
        "line" => EdgeCurve::Line(
            Line::new(vec3(field(val, "origin")), vec3(field(val, "direction")))
                .map_err(curve_bridge)?,
        ),
        "line-segment" => EdgeCurve::LineSegment(
            LineSegment::new(vec3(field(val, "start")), vec3(field(val, "end")))
                .map_err(curve_bridge)?,
        ),
        "circle" => EdgeCurve::Circle(circle_from_json(val)?),
        "arc" => EdgeCurve::Arc(
            Arc::new(
                circle_from_json(field(val, "circle"))?,
                num(val, "first"),
                num(val, "last"),
            )
            .map_err(curve_bridge)?,
        ),
        "ellipse" => EdgeCurve::Ellipse(ellipse_from_json(val)?),
        "elliptical-arc" => EdgeCurve::EllipticalArc(
            EllipticalArc::new(
                ellipse_from_json(field(val, "ellipse"))?,
                num(val, "first"),
                num(val, "last"),
            )
            .map_err(curve_bridge)?,
        ),
        "hyperbola" => EdgeCurve::Hyperbola(hyperbola_from_json(val)?),
        "arc-of-hyperbola" => EdgeCurve::ArcOfHyperbola(
            ArcOfHyperbola::new(
                hyperbola_from_json(field(val, "hyperbola"))?,
                num(val, "first"),
                num(val, "last"),
            )
            .map_err(curve_bridge)?,
        ),
        "parabola" => EdgeCurve::Parabola(parabola_from_json(val)?),
        "arc-of-parabola" => EdgeCurve::ArcOfParabola(
            ArcOfParabola::new(
                parabola_from_json(field(val, "parabola"))?,
                num(val, "first"),
                num(val, "last"),
            )
            .map_err(curve_bridge)?,
        ),
        "bezier" => {
            let poles = vec3s(field(val, "poles"));
            let weights = floats(field(val, "weights")).unwrap_or_default();
            EdgeCurve::BezierCurve(
                BezierCurve::with_range(poles, weights, num(val, "first"), num(val, "last"))
                    .map_err(curve_bridge)?,
            )
        }
        "bspline" => EdgeCurve::BSplineCurve(nurbs_from_json(val)?),
        other => return Err(fail(format!("unknown edge-curve tag {other}"))),
    };
    Ok(curve)
}

fn surface_spec_to_json(spec: &ferrocad_geom::SurfaceSpec) -> String {
    use ferrocad_geom::SurfaceSpec as R;
    let value = match spec {
        R::Plane {
            origin,
            normal,
            x_dir,
            direct,
        } => serde_json::json!({
            "tag": "plane",
            "val": { "origin": vec3_value(*origin), "normal": vec3_value(*normal), "xDir": vec3_value(*x_dir), "direct": *direct },
        }),
        R::Cylinder {
            origin,
            axis,
            x_dir,
            radius,
            direct,
        } => serde_json::json!({
            "tag": "cylinder",
            "val": { "origin": vec3_value(*origin), "axis": vec3_value(*axis), "xDir": vec3_value(*x_dir), "radius": *radius, "direct": *direct },
        }),
        R::Cone {
            origin,
            axis,
            x_dir,
            radius,
            semi_angle,
            direct,
        } => serde_json::json!({
            "tag": "cone",
            "val": { "origin": vec3_value(*origin), "axis": vec3_value(*axis), "xDir": vec3_value(*x_dir), "radius": *radius, "semiAngle": *semi_angle, "direct": *direct },
        }),
        R::Sphere {
            center,
            axis,
            x_dir,
            radius,
            direct,
        } => serde_json::json!({
            "tag": "sphere",
            "val": { "center": vec3_value(*center), "axis": vec3_value(*axis), "xDir": vec3_value(*x_dir), "radius": *radius, "direct": *direct },
        }),
        R::Torus {
            center,
            axis,
            x_dir,
            major_radius,
            minor_radius,
            direct,
        } => serde_json::json!({
            "tag": "torus",
            "val": { "center": vec3_value(*center), "axis": vec3_value(*axis), "xDir": vec3_value(*x_dir), "majorRadius": *major_radius, "minorRadius": *minor_radius, "direct": *direct },
        }),
    };
    value.to_string()
}

fn surface_data_from_json(json: &str) -> Result<ferrocad_geom::SurfaceData, GeomError> {
    use ferrocad_geom::SurfaceData as R;
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| fail(e.to_string()))?;
    let tag = value.get("tag").and_then(|v| v.as_str()).unwrap_or("");
    let val = field(&value, "val");
    let data = match tag {
        "plane" => R::Plane {
            origin: vec3(field(val, "origin")),
            x_dir: vec3(field(val, "xDir")),
            y_dir: vec3(field(val, "yDir")),
            normal: vec3(field(val, "normal")),
        },
        "cylinder" => R::Cylinder {
            origin: vec3(field(val, "origin")),
            axis: vec3(field(val, "axis")),
            x_dir: vec3(field(val, "xDir")),
            radius: num(val, "radius"),
            direct: bool_of(val, "direct"),
        },
        "sphere" => R::Sphere {
            center: vec3(field(val, "center")),
            axis: vec3(field(val, "axis")),
            x_dir: vec3(field(val, "xDir")),
            radius: num(val, "radius"),
            direct: bool_of(val, "direct"),
        },
        "cone" => R::Cone {
            origin: vec3(field(val, "origin")),
            axis: vec3(field(val, "axis")),
            x_dir: vec3(field(val, "xDir")),
            radius: num(val, "radius"),
            semi_angle: num(val, "semiAngle"),
            direct: bool_of(val, "direct"),
        },
        "torus" => R::Torus {
            center: vec3(field(val, "center")),
            axis: vec3(field(val, "axis")),
            x_dir: vec3(field(val, "xDir")),
            major_radius: num(val, "majorRadius"),
            minor_radius: num(val, "minorRadius"),
            direct: bool_of(val, "direct"),
        },
        "other" => R::Other {
            type_id: val
                .get("typeId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        },
        other => return Err(fail(format!("unknown surface-data tag {other}"))),
    };
    Ok(data)
}

fn pcurve_from_json(json: &str) -> Result<ferrocad_geom::Bspline2dData, GeomError> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| fail(e.to_string()))?;
    let poles = value
        .get("poles")
        .and_then(|v| v.as_array())
        .map(|poles| {
            poles
                .iter()
                .map(|pole| (num(pole, "u"), num(pole, "v")))
                .collect()
        })
        .unwrap_or_default();
    Ok(ferrocad_geom::Bspline2dData {
        degree: int_of(&value, "degree"),
        periodic: bool_of(&value, "periodic"),
        rational: bool_of(&value, "rational"),
        poles,
        weights: floats(field(&value, "weights")).unwrap_or_default(),
        knots: floats(field(&value, "knots")).unwrap_or_default(),
        multiplicities: ints(field(&value, "multiplicities")).unwrap_or_default(),
        first_parameter: num(&value, "firstParameter"),
        last_parameter: num(&value, "lastParameter"),
    })
}

fn bspline_surface_data_from_json(
    json: &str,
) -> Result<ferrocad_geom::BsplineSurfaceData, GeomError> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| fail(e.to_string()))?;
    Ok(ferrocad_geom::BsplineSurfaceData {
        u_knots: floats(field(&value, "uKnots")).unwrap_or_default(),
        v_knots: floats(field(&value, "vKnots")).unwrap_or_default(),
        u_bounds: (
            num(field(&value, "uBounds"), "first"),
            num(field(&value, "uBounds"), "last"),
        ),
        v_bounds: (
            num(field(&value, "vBounds"), "first"),
            num(field(&value, "vBounds"), "last"),
        ),
    })
}

fn nurbs_curve_to_json(curve: &ferrocad_curves::NurbsCurve) -> String {
    nurbs_value(curve).to_string()
}

fn nurbs_curve_from_json(json: &str) -> Result<ferrocad_curves::NurbsCurve, GeomError> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| fail(e.to_string()))?;
    nurbs_from_json(&value)
}

fn bspline_edit_to_json(edit: &ferrocad_geom::BsplineEdit) -> String {
    use ferrocad_geom::BsplineEdit as R;
    let value = match edit {
        R::IncreaseDegree { degree } => {
            serde_json::json!({ "tag": "increase-degree", "val": { "degree": *degree } })
        }
        R::IncreaseMultiplicity {
            index,
            multiplicity,
        } => serde_json::json!({
            "tag": "increase-multiplicity",
            "val": { "index": *index, "multiplicity": *multiplicity },
        }),
        R::IncreaseMultiplicityRange {
            from_index,
            to_index,
            multiplicity,
        } => serde_json::json!({
            "tag": "increase-multiplicity-range",
            "val": { "fromIndex": *from_index, "toIndex": *to_index, "multiplicity": *multiplicity },
        }),
        R::IncrementMultiplicity {
            from_index,
            to_index,
            increment,
        } => serde_json::json!({
            "tag": "increment-multiplicity",
            "val": { "fromIndex": *from_index, "toIndex": *to_index, "increment": *increment },
        }),
        R::InsertKnots {
            knots,
            multiplicities,
            tolerance,
            add,
        } => serde_json::json!({
            "tag": "insert-knots",
            "val": { "knots": knots, "multiplicities": multiplicities, "tolerance": *tolerance, "add": *add },
        }),
        R::SetKnot {
            index,
            value: knot,
            multiplicity,
        } => serde_json::json!({
            "tag": "set-knot",
            "val": { "index": *index, "value": *knot, "multiplicity": *multiplicity },
        }),
        R::Segment { u1, u2 } => {
            serde_json::json!({ "tag": "segment", "val": { "u1": *u1, "u2": *u2 } })
        }
        R::RemoveKnot {
            index,
            multiplicity,
            tolerance,
        } => serde_json::json!({
            "tag": "remove-knot",
            "val": { "index": *index, "multiplicity": *multiplicity, "tolerance": *tolerance },
        }),
        R::SetPeriodicity { periodic } => serde_json::json!({
            "tag": "set-periodicity",
            "val": { "periodic": *periodic },
        }),
    };
    value.to_string()
}

fn shape_from_id(id: i32) -> Option<Shape> {
    (id >= 0).then(|| make_shape(id))
}

fn parse_vec3(text: &str) -> Option<Vector3> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(vec3(&value))
}

fn parse_shape_ids(text: &str) -> Vec<Shape> {
    let ids: Vec<i32> = serde_json::from_str(text).unwrap_or_default();
    ids.into_iter().map(make_shape).collect()
}

fn tolerance_kind_name(kind: ToleranceKind) -> &'static str {
    match kind {
        ToleranceKind::All => "all",
        ToleranceKind::Vertex => "vertex",
        ToleranceKind::Edge => "edge",
        ToleranceKind::Face => "face",
        ToleranceKind::Wire => "wire",
        ToleranceKind::Shell => "shell",
        ToleranceKind::Solid => "solid",
    }
}

fn static_shape_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "Compound" => "Compound",
        "CompSolid" => "CompSolid",
        "Solid" => "Solid",
        "Shell" => "Shell",
        "Face" => "Face",
        "Wire" => "Wire",
        "Edge" => "Edge",
        "Vertex" => "Vertex",
        "Shape" => "Shape",
        _ => return None,
    })
}

fn static_orientation(name: &str) -> Option<&'static str> {
    Some(match name {
        "Forward" => "Forward",
        "Reversed" => "Reversed",
        "Internal" => "Internal",
        "External" => "External",
        _ => return None,
    })
}

fn element_kind_name(kind: ElementKind) -> &'static str {
    match kind {
        ElementKind::Solid => "solid",
        ElementKind::Shell => "shell",
        ElementKind::Face => "face",
        ElementKind::Wire => "wire",
        ElementKind::Edge => "edge",
        ElementKind::Vertex => "vertex",
    }
}

fn element_kind_from(name: &str) -> Option<ElementKind> {
    Some(match name {
        "solid" => ElementKind::Solid,
        "shell" => ElementKind::Shell,
        "face" => ElementKind::Face,
        "wire" => ElementKind::Wire,
        "edge" => ElementKind::Edge,
        "vertex" => ElementKind::Vertex,
        _ => return None,
    })
}

fn continuity_from(name: &str) -> Option<Continuity> {
    Some(match name {
        "c0" => Continuity::C0,
        "g1" => Continuity::G1,
        "c1" => Continuity::C1,
        "g2" => Continuity::G2,
        "c2" => Continuity::C2,
        _ => return None,
    })
}

/// Map the guest's advertised ops to bits, keeping only what the WIT world
/// exposes (the same wired set as the desktop host).
fn decode_capabilities(json: &str) -> Capabilities {
    let ops: Vec<String> = serde_json::from_str(json).unwrap_or_default();
    let mut capabilities = Capabilities::empty();
    for op in ops {
        capabilities = capabilities.union(match op.as_str() {
            "booleans" => Capabilities::BOOLEANS,
            "fillet" => Capabilities::FILLET,
            "chamfer" => Capabilities::CHAMFER,
            "tessellation" => Capabilities::TESSELLATION,
            "topology" => Capabilities::TOPOLOGY,
            _ => Capabilities::empty(),
        });
    }
    capabilities
}

fn vec3_json(value: Vector3) -> String {
    serde_json::json!({ "x": value.x, "y": value.y, "z": value.z }).to_string()
}

impl GeometryBackend for WitBridgeBackend {
    fn make_box(&self, length: f64, width: f64, height: f64) -> Result<Shape, GeomError> {
        js_make_box(length, width, height)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_sphere(&self, radius: f64, center: Vector3) -> Result<Shape, GeomError> {
        js_make_sphere(radius, &vec3_json(center))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_cylinder(
        &self,
        radius: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, GeomError> {
        js_make_cylinder(radius, height, &vec3_json(base), &vec3_json(direction))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_cone(
        &self,
        radius1: f64,
        radius2: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, GeomError> {
        js_make_cone(
            radius1,
            radius2,
            height,
            &vec3_json(base),
            &vec3_json(direction),
        )
        .map(make_shape)
        .map_err(bridge)
    }

    fn make_vertex(&self, point: Vector3) -> Result<Shape, GeomError> {
        js_make_vertex(&vec3_json(point))
            .map(make_shape)
            .map_err(bridge)
    }

    fn load_shape(&self, bytes: &[u8]) -> Option<Shape> {
        js_load_shape(js_sys::Uint8Array::from(bytes))
            .ok()
            .filter(|id| *id >= 0)
            .map(make_shape)
    }

    fn save_shape(&self, shape: &Shape) -> Vec<u8> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        js_save_shape(id)
            .map(|bytes| bytes.to_vec())
            .unwrap_or_default()
    }

    fn fillet(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, GeomError> {
        let names: Vec<&str> = edges.iter().map(|edge| edge.name.as_str()).collect();
        let json = serde_json::to_string(&names).map_err(|error| fail(error.to_string()))?;
        let id = js_fillet(shape_id(shape)?, &json, radius).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn fuse(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let id = js_fuse(shape_id(a)?, shape_id(b)?, tolerance).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn cut(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let id = js_cut(shape_id(a)?, shape_id(b)?, tolerance).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn place(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        js_place(shape_id(shape)?, &placement_json(placement))
            .map(make_shape)
            .map_err(bridge)
    }

    fn moved(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        js_moved(shape_id(shape)?, &placement_json(placement))
            .map(make_shape)
            .map_err(bridge)
    }

    fn transform_geometry(
        &self,
        shape: &Shape,
        matrix: &Matrix4,
        _copy: bool,
    ) -> Result<Shape, GeomError> {
        let json = serde_json::json!({ "m": matrix.m }).to_string();
        js_transform_geometry(shape_id(shape)?, &json)
            .map(make_shape)
            .map_err(bridge)
    }

    fn bounds(&self, shape: &Shape) -> Option<(Vector3, Vector3)> {
        let id = shape_id(shape).ok()?;
        let json = js_bounds(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        Some((vec3(value.get("min")?), vec3(value.get("max")?)))
    }

    fn mass_properties(&self, shape: &Shape) -> Option<MassProperties> {
        let id = shape_id(shape).ok()?;
        let json = js_mass_properties(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        Some(MassProperties {
            length: num(&value, "length"),
            area: num(&value, "area"),
            volume: num(&value, "volume"),
            center_of_mass: vec3(value.get("center")?),
        })
    }

    fn static_moments(&self, shape: &Shape) -> Option<[f64; 3]> {
        let id = shape_id(shape).ok()?;
        let json = js_static_moments(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        Some([num(&value, "x"), num(&value, "y"), num(&value, "z")])
    }

    fn inertia_matrix(&self, shape: &Shape) -> Option<Matrix4> {
        let id = shape_id(shape).ok()?;
        let json = js_inertia_matrix(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        let m: [f64; 16] = floats(value.get("m")?)?.try_into().ok()?;
        Some(Matrix4::from_values(m))
    }

    fn principal_properties(&self, shape: &Shape) -> Option<PrincipalProperties> {
        let id = shape_id(shape).ok()?;
        let json = js_principal_properties(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        let moments = floats(value.get("moments")?)?;
        let gyration = floats(value.get("radiusOfGyration")?)?;
        let axes = value.get("axes")?.as_array()?;
        if moments.len() != 3 || gyration.len() != 3 || axes.len() != 3 {
            return None;
        }
        Some(PrincipalProperties {
            symmetry_axis: value.get("symmetryAxis")?.as_bool()?,
            symmetry_point: value.get("symmetryPoint")?.as_bool()?,
            moments: (moments[0], moments[1], moments[2]),
            axes: (vec3(&axes[0]), vec3(&axes[1]), vec3(&axes[2])),
            radius_of_gyration: (gyration[0], gyration[1], gyration[2]),
        })
    }

    fn shape_type(&self, shape: &Shape) -> Option<&'static str> {
        let id = shape_id(shape).ok()?;
        let name = js_shape_type(id).ok()?;
        static_shape_type(&name)
    }

    fn orientation(&self, shape: &Shape) -> Option<&'static str> {
        let id = shape_id(shape).ok()?;
        let name = js_orientation(id).ok()?;
        static_orientation(&name)
    }

    fn shape_tolerance(&self, shape: &Shape) -> Result<f64, GeomError> {
        js_shape_tolerance(shape_id(shape)?).map_err(bridge)
    }

    fn shape_hash(&self, shape: &Shape) -> Result<u64, GeomError> {
        let text = js_shape_hash(shape_id(shape)?).map_err(bridge)?;
        text.parse()
            .map_err(|error: std::num::ParseIntError| fail(error.to_string()))
    }

    fn is_valid(&self, shape: &Shape) -> bool {
        shape_id(shape)
            .ok()
            .and_then(|id| js_is_valid(id).ok())
            .unwrap_or(false)
    }

    fn element_kind(&self, shape: &Shape) -> Option<ElementKind> {
        let id = shape_id(shape).ok()?;
        let name = js_element_kind(id).ok()?;
        element_kind_from(&name)
    }

    fn count_sub_shapes(&self, shape: &Shape, kind: &str) -> Result<usize, GeomError> {
        let text = js_count_sub_shapes(shape_id(shape)?, kind).map_err(bridge)?;
        text.parse()
            .map_err(|error: std::num::ParseIntError| fail(error.to_string()))
    }

    fn tessellate(
        &self,
        shape: &Shape,
        options: &TessellationOptions,
    ) -> Result<Tessellation, GeomError> {
        let bytes =
            js_tessellate_binary(shape_id(shape)?, &options_json(options)).map_err(bridge)?;
        decode_tessellation(&bytes.to_vec()).map_err(|error| Box::new(error) as GeomError)
    }

    fn elements(&self, shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        let Ok(json) = js_elements(id, element_kind_name(kind)) else {
            return Vec::new();
        };
        let entries: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap_or_default();
        entries
            .into_iter()
            .filter_map(|entry| {
                Some(ElementRef {
                    shape: make_shape(entry.get("id")?.as_i64()? as i32),
                    name: entry.get("name")?.as_str()?.to_string(),
                })
            })
            .collect()
    }

    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape> {
        let id = shape_id(shape).ok()?;
        let child = js_resolve(id, name).ok()?;
        (child >= 0).then(|| make_shape(child))
    }

    fn is_degenerate(&self, edge: &Shape) -> Result<bool, GeomError> {
        js_is_degenerate(shape_id(edge)?).map_err(bridge)
    }

    fn sub_shapes_of_type(&self, shape: &Shape, kind: &str) -> Vec<Shape> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        js_sub_shapes_of_type(id, kind)
            .map(|json| parse_shape_ids(&json))
            .unwrap_or_default()
    }

    fn relocate(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        js_relocate(shape_id(shape)?, &placement_json(placement))
            .map(make_shape)
            .map_err(bridge)
    }

    fn transform(&self, shape: &Shape, matrix: &Matrix4) -> Result<Shape, GeomError> {
        let json = serde_json::json!({ "m": matrix.m }).to_string();
        js_transform(shape_id(shape)?, &json)
            .map(make_shape)
            .map_err(bridge)
    }

    fn general_transform(&self, shape: &Shape, matrix: &Matrix4) -> Result<Shape, GeomError> {
        let json = serde_json::json!({ "m": matrix.m }).to_string();
        js_general_transform(shape_id(shape)?, &json)
            .map(make_shape)
            .map_err(bridge)
    }

    fn sew(&self, shape: &Shape, tolerance: f64) -> Result<Shape, GeomError> {
        js_sew(shape_id(shape)?, tolerance)
            .map(make_shape)
            .map_err(bridge)
    }

    fn reversed(&self, shape: &Shape) -> Result<Shape, GeomError> {
        js_reversed(shape_id(shape)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn edge_first_vertex(&self, edge: &Shape) -> Result<Shape, GeomError> {
        js_edge_first_vertex(shape_id(edge)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn edge_last_vertex(&self, edge: &Shape) -> Result<Shape, GeomError> {
        js_edge_last_vertex(shape_id(edge)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn outer_wire(&self, shape: &Shape) -> Option<Shape> {
        shape_from_id(js_outer_wire(shape_id(shape).ok()?).ok()?)
    }

    fn clean(&self, shape: &Shape) -> Option<Shape> {
        shape_from_id(js_clean(shape_id(shape).ok()?).ok()?)
    }

    fn refine(&self, shape: &Shape) -> Option<OpResult> {
        let shape = shape_from_id(js_refine(shape_id(shape).ok()?).ok()?)?;
        Some(OpResult::new(shape, History::default()))
    }

    fn children(&self, shape: &Shape) -> Vec<Shape> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        js_children(id)
            .map(|json| parse_shape_ids(&json))
            .unwrap_or_default()
    }

    fn vertex_point(&self, shape: &Shape) -> Option<Vector3> {
        parse_vec3(&js_vertex_point(shape_id(shape).ok()?).ok()?)
    }

    fn line_direction(&self, edge: &Shape) -> Option<Vector3> {
        parse_vec3(&js_line_direction(shape_id(edge).ok()?).ok()?)
    }

    fn planar_normal(&self, shape: &Shape) -> Option<Vector3> {
        parse_vec3(&js_planar_normal(shape_id(shape).ok()?).ok()?)
    }

    fn optimal_bounds(
        &self,
        shape: &Shape,
        use_triangulation: bool,
        use_tolerance: bool,
    ) -> Option<(Vector3, Vector3)> {
        let id = shape_id(shape).ok()?;
        let json = js_optimal_bounds(id, use_triangulation, use_tolerance).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        Some((vec3(value.get("min")?), vec3(value.get("max")?)))
    }

    fn edge_parameter_range(&self, edge: &Shape) -> Result<(f64, f64), GeomError> {
        let json = js_edge_parameter_range(shape_id(edge)?).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((num(&value, "first"), num(&value, "last")))
    }

    fn face_parameter_range(&self, face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        let json = js_face_parameter_range(shape_id(face)?).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((
            num(&value, "u0"),
            num(&value, "u1"),
            num(&value, "v0"),
            num(&value, "v1"),
        ))
    }

    fn surface_bounds(&self, face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        let json = js_surface_bounds(shape_id(face)?).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((
            num(&value, "u0"),
            num(&value, "u1"),
            num(&value, "v0"),
            num(&value, "v1"),
        ))
    }

    fn surface_periodicity(&self, face: &Shape) -> Result<(bool, bool, f64, f64), GeomError> {
        let json = js_surface_periodicity(shape_id(face)?).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((
            value
                .get("uPeriodic")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            value
                .get("vPeriodic")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            num(&value, "uPeriod"),
            num(&value, "vPeriod"),
        ))
    }

    fn face_is_part_of_domain(&self, face: &Shape, u: f64, v: f64) -> Result<bool, GeomError> {
        js_face_is_part_of_domain(shape_id(face)?, u, v).map_err(bridge)
    }

    fn edge_value_at(&self, edge: &Shape, t: f64) -> Result<Vector3, GeomError> {
        let json = js_edge_value_at(shape_id(edge)?, t).map_err(bridge)?;
        parse_vec3(&json).ok_or_else(|| fail("the bridge returned no edge point"))
    }

    fn edge_derivative_at(&self, edge: &Shape, t: f64, order: i32) -> Result<Vector3, GeomError> {
        let json = js_edge_derivative_at(shape_id(edge)?, t, order).map_err(bridge)?;
        parse_vec3(&json).ok_or_else(|| fail("the bridge returned no edge derivative"))
    }

    fn edge_curvature_at(&self, edge: &Shape, t: f64) -> Result<f64, GeomError> {
        js_edge_curvature_at(shape_id(edge)?, t).map_err(bridge)
    }

    fn edge_parameter_by_length(
        &self,
        edge: &Shape,
        length: f64,
        tolerance: f64,
    ) -> Result<f64, GeomError> {
        js_edge_parameter_by_length(shape_id(edge)?, length, tolerance).map_err(bridge)
    }

    fn edge_discretize(
        &self,
        edge: &Shape,
        mode: i32,
        value: f64,
        curvature: f64,
        minimum: i32,
        first: f64,
        last: f64,
    ) -> Result<Vec<Vector3>, GeomError> {
        let json = js_edge_discretize(
            shape_id(edge)?,
            mode,
            value,
            curvature,
            minimum,
            first,
            last,
        )
        .map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        let points = value
            .as_array()
            .ok_or_else(|| fail("the bridge returned no edge points"))?;
        Ok(points.iter().map(vec3).collect())
    }

    fn face_value_at(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let json = js_face_value_at(shape_id(face)?, u, v).map_err(bridge)?;
        parse_vec3(&json).ok_or_else(|| fail("the bridge returned no face point"))
    }

    fn face_curvature_at(&self, face: &Shape, u: f64, v: f64) -> Result<(f64, f64), GeomError> {
        let json = js_face_curvature_at(shape_id(face)?, u, v).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((num(&value, "min"), num(&value, "max")))
    }

    fn face_derivative_at(
        &self,
        face: &Shape,
        u: f64,
        v: f64,
        order: i32,
    ) -> Result<(Vector3, Vector3), GeomError> {
        let json = js_face_derivative_at(shape_id(face)?, u, v, order).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((
            vec3(value.get("du").ok_or_else(|| fail("missing du"))?),
            vec3(value.get("dv").ok_or_else(|| fail("missing dv"))?),
        ))
    }

    fn face_uv_nodes(&self, face: &Shape) -> Result<Vec<(f64, f64)>, GeomError> {
        let json = js_face_uv_nodes(shape_id(face)?).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        let nodes = value
            .as_array()
            .ok_or_else(|| fail("the bridge returned no UV nodes"))?;
        Ok(nodes
            .iter()
            .map(|node| (num(node, "u"), num(node, "v")))
            .collect())
    }

    fn surface_normal(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let json = js_surface_normal(shape_id(face)?, u, v).map_err(bridge)?;
        parse_vec3(&json).ok_or_else(|| fail("the bridge returned no surface normal"))
    }

    fn surface_parameter(&self, face: &Shape, point: Vector3) -> Result<(f64, f64), GeomError> {
        let point = serde_json::json!({ "x": point.x, "y": point.y, "z": point.z }).to_string();
        let json = js_surface_parameter(shape_id(face)?, &point).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((num(&value, "u"), num(&value, "v")))
    }

    fn surface_curvature(&self, face: &Shape, u: f64, v: f64) -> Result<(f64, f64), GeomError> {
        let json = js_surface_curvature(shape_id(face)?, u, v).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok((num(&value, "min"), num(&value, "max")))
    }

    fn global_tolerance(&self, shape: &Shape, mode: i32) -> Result<f64, GeomError> {
        js_global_tolerance(shape_id(shape)?, mode).map_err(bridge)
    }

    fn is_closed(&self, shape: &Shape) -> Result<bool, GeomError> {
        js_is_closed(shape_id(shape)?).map_err(bridge)
    }

    fn is_equal(&self, a: &Shape, b: &Shape) -> Result<bool, GeomError> {
        js_is_equal(shape_id(a)?, shape_id(b)?).map_err(bridge)
    }

    fn is_partner(&self, a: &Shape, b: &Shape) -> Result<bool, GeomError> {
        js_is_partner(shape_id(a)?, shape_id(b)?).map_err(bridge)
    }

    fn dist_to_shape(&self, first: &Shape, second: &Shape) -> Result<ShapeDistance, GeomError> {
        let json = js_dist_to_shape(shape_id(first)?, shape_id(second)?).map_err(bridge)?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| fail(error.to_string()))?;
        Ok(ShapeDistance {
            distance: num(&value, "distance"),
            first: vec3(
                value
                    .get("first")
                    .ok_or_else(|| fail("missing first point"))?,
            ),
            second: vec3(
                value
                    .get("second")
                    .ok_or_else(|| fail("missing second point"))?,
            ),
        })
    }

    fn to_nurbs(&self, shape: &Shape) -> Result<Shape, GeomError> {
        js_to_nurbs(shape_id(shape)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn complement(&self, shape: &Shape) -> Result<Shape, GeomError> {
        js_complement(shape_id(shape)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn shell_free_edges(&self, shell: &Shape) -> Result<Shape, GeomError> {
        js_shell_free_edges(shape_id(shell)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn face_validate(&self, face: &Shape) -> Result<Shape, GeomError> {
        js_face_validate(shape_id(face)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn fix_shape(
        &self,
        shape: &Shape,
        precision: f64,
        min_tolerance: f64,
        max_tolerance: f64,
    ) -> Result<Shape, GeomError> {
        js_fix_shape(shape_id(shape)?, precision, min_tolerance, max_tolerance)
            .map(make_shape)
            .map_err(bridge)
    }

    fn connect_edges_to_wires(
        &self,
        shape: &Shape,
        shared: bool,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        js_connect_edges_to_wires(shape_id(shape)?, shared, tolerance)
            .map(make_shape)
            .map_err(bridge)
    }

    fn split_edge(&self, edge: &Shape, parameters: &[f64]) -> Result<Shape, GeomError> {
        let json = serde_json::to_string(parameters).map_err(|error| fail(error.to_string()))?;
        js_split_edge(shape_id(edge)?, &json)
            .map(make_shape)
            .map_err(bridge)
    }

    fn with_orientation(&self, shape: &Shape, orientation: &str) -> Result<Shape, GeomError> {
        js_with_orientation(shape_id(shape)?, orientation)
            .map(make_shape)
            .map_err(bridge)
    }

    fn section(&self, a: &Shape, b: &Shape) -> Result<Shape, GeomError> {
        js_section(shape_id(a)?, shape_id(b)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn slice(
        &self,
        shape: &Shape,
        direction: Vector3,
        distance: f64,
    ) -> Result<Vec<Shape>, GeomError> {
        let direction = serde_json::json!({
            "x": direction.x,
            "y": direction.y,
            "z": direction.z,
        })
        .to_string();
        let json = js_slice(shape_id(shape)?, &direction, distance).map_err(bridge)?;
        Ok(parse_shape_ids(&json))
    }

    fn is_seam(&self, edge: &Shape, face: &Shape) -> Result<bool, GeomError> {
        js_is_seam(shape_id(edge)?, shape_id(face)?).map_err(bridge)
    }

    fn is_inside(
        &self,
        shape: &Shape,
        point: Vector3,
        tolerance: f64,
        check_face: bool,
    ) -> Result<bool, GeomError> {
        let point = serde_json::json!({ "x": point.x, "y": point.y, "z": point.z }).to_string();
        js_is_inside(shape_id(shape)?, &point, tolerance, check_face).map_err(bridge)
    }

    fn face_normal_at(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let json = js_face_normal_at(shape_id(face)?, u, v).map_err(bridge)?;
        parse_vec3(&json).ok_or_else(|| fail("the bridge returned no face normal"))
    }

    fn brep_string(&self, shape: &Shape) -> Result<String, GeomError> {
        js_brep_string(shape_id(shape)?).map_err(bridge)
    }

    fn dump_string(&self, shape: &Shape) -> Result<String, GeomError> {
        js_dump_string(shape_id(shape)?).map_err(bridge)
    }

    fn brep_binary(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        js_brep_binary(shape_id(shape)?)
            .map(|bytes| bytes.to_vec())
            .map_err(bridge)
    }

    fn step_bytes(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        js_step_bytes(shape_id(shape)?)
            .map(|bytes| bytes.to_vec())
            .map_err(bridge)
    }

    fn iges_bytes(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        js_iges_bytes(shape_id(shape)?)
            .map(|bytes| bytes.to_vec())
            .map_err(bridge)
    }

    fn stl_bytes(&self, shape: &Shape, deflection: f64) -> Result<Vec<u8>, GeomError> {
        js_stl_bytes(shape_id(shape)?, deflection)
            .map(|bytes| bytes.to_vec())
            .map_err(bridge)
    }

    fn tolerance_in(
        &self,
        shape: &Shape,
        minimum: f64,
        maximum: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        let json = js_tolerance_in(
            shape_id(shape)?,
            minimum,
            maximum,
            tolerance_kind_name(kind),
        )
        .map_err(bridge)?;
        Ok(parse_shape_ids(&json))
    }

    fn tolerance_over(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        let json = js_tolerance_over(shape_id(shape)?, value, tolerance_kind_name(kind))
            .map_err(bridge)?;
        Ok(parse_shape_ids(&json))
    }

    fn child_shapes_of_type(
        &self,
        shape: &Shape,
        kind: &str,
        avoid: Option<&str>,
    ) -> Result<Vec<Shape>, GeomError> {
        let json = js_child_shapes_of_type(shape_id(shape)?, kind, avoid).map_err(bridge)?;
        Ok(parse_shape_ids(&json))
    }

    fn common(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let id = js_common(shape_id(a)?, shape_id(b)?, tolerance).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn chamfer(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        d1: f64,
        d2: Option<f64>,
    ) -> Result<OpResult, GeomError> {
        let names: Vec<&str> = edges.iter().map(|edge| edge.name.as_str()).collect();
        let json = serde_json::to_string(&names).map_err(|error| fail(error.to_string()))?;
        let id = js_chamfer(shape_id(shape)?, &json, d1, d2).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn revolve(
        &self,
        shape: &Shape,
        center: Vector3,
        axis: Vector3,
        angle: f64,
    ) -> Result<Shape, GeomError> {
        let center = serde_json::json!({ "x": center.x, "y": center.y, "z": center.z }).to_string();
        let axis = serde_json::json!({ "x": axis.x, "y": axis.y, "z": axis.z }).to_string();
        js_revolve(shape_id(shape)?, &center, &axis, angle)
            .map(make_shape)
            .map_err(bridge)
    }

    fn ancestors(&self, shape: &Shape, element: &ElementRef, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        let Ok(json) = js_ancestors(id, &element.name, element_kind_name(kind)) else {
            return Vec::new();
        };
        let entries: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap_or_default();
        entries
            .into_iter()
            .filter_map(|entry| {
                Some(ElementRef {
                    shape: make_shape(entry.get("id")?.as_i64()? as i32),
                    name: entry.get("name")?.as_str()?.to_string(),
                })
            })
            .collect()
    }

    fn continuity(&self, shape: &Shape, a: &ElementRef, b: &ElementRef) -> Option<Continuity> {
        let id = shape_id(shape).ok()?;
        let name = js_continuity(id, &a.name, &b.name).ok()??;
        continuity_from(&name)
    }

    fn general_fuse(
        &self,
        shapes: &[Shape],
        tolerance: f64,
    ) -> Result<(Shape, Vec<Vec<Shape>>), GeomError> {
        let ids: Vec<i32> = shapes.iter().map(shape_id).collect::<Result<_, _>>()?;
        let json = serde_json::to_string(&ids).map_err(|error| fail(error.to_string()))?;
        let id = js_general_fuse(&json, tolerance).map_err(bridge)?;
        Ok((make_shape(id), vec![Vec::new(); shapes.len()]))
    }

    fn make_compound(&self, shapes: &[Shape]) -> Result<Shape, GeomError> {
        let ids: Vec<i32> = shapes.iter().map(shape_id).collect::<Result<_, _>>()?;
        let json = serde_json::to_string(&ids).map_err(|error| fail(error.to_string()))?;
        js_make_compound(&json).map(make_shape).map_err(bridge)
    }

    fn from_step_bytes(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        js_from_step_bytes(js_sys::Uint8Array::from(bytes))
            .map(make_shape)
            .map_err(bridge)
    }

    fn from_brep_string(&self, brep: &str) -> Result<Shape, GeomError> {
        js_from_brep_string(brep).map(make_shape).map_err(bridge)
    }

    fn from_brep_binary(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        js_from_brep_binary(js_sys::Uint8Array::from(bytes))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_wire(&self, edges: &[Shape]) -> Result<Shape, GeomError> {
        let ids: Vec<i32> = edges.iter().map(shape_id).collect::<Result<_, _>>()?;
        js_make_wire(&ids_json(&ids))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_face(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        let ids: Vec<i32> = wires.iter().map(shape_id).collect::<Result<_, _>>()?;
        js_make_face(&ids_json(&ids))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_shell(&self, faces: &[Shape]) -> Result<Shape, GeomError> {
        let ids: Vec<i32> = faces.iter().map(shape_id).collect::<Result<_, _>>()?;
        js_make_shell(&ids_json(&ids))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_filled_face(&self, edges: &[Shape]) -> Result<Shape, GeomError> {
        let ids: Vec<i32> = edges.iter().map(shape_id).collect::<Result<_, _>>()?;
        js_make_filled_face(&ids_json(&ids))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_solid(&self, shell: &Shape) -> Result<Shape, GeomError> {
        js_make_solid(shape_id(shell)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_loft(&self, wires: &[Shape], solid: bool) -> Result<Shape, GeomError> {
        let ids: Vec<i32> = wires.iter().map(shape_id).collect::<Result<_, _>>()?;
        js_make_loft(&ids_json(&ids), solid)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_ruled_surface(&self, first: &Shape, second: &Shape) -> Result<Shape, GeomError> {
        js_make_ruled_surface(shape_id(first)?, shape_id(second)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_pipe(
        &self,
        spine: &Shape,
        profile: &Shape,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        js_make_pipe(shape_id(spine)?, shape_id(profile)?, tolerance)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_bspline_edge(&self, points: &[Vector3], periodic: bool) -> Result<Shape, GeomError> {
        js_make_bspline_edge(&points_json(points), periodic)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_bspline_poles(
        &self,
        poles: &[Vector3],
        degree: i32,
        periodic: bool,
    ) -> Result<Shape, GeomError> {
        js_make_bspline_poles(&points_json(poles), degree, periodic)
            .map(make_shape)
            .map_err(bridge)
    }

    fn bspline_surface_face(&self, rows: &[Vec<Vector3>]) -> Result<Shape, GeomError> {
        js_bspline_surface_face(&rows_json(rows))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_shape_from_mesh(
        &self,
        points: &[Vector3],
        facets: &[[usize; 3]],
        tolerance: f64,
        sew: bool,
    ) -> Result<Shape, GeomError> {
        js_make_shape_from_mesh(&points_json(points), &facets_json(facets), tolerance, sew)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_helix(
        &self,
        pitch: f64,
        height: f64,
        radius: f64,
        angle: f64,
        left: bool,
    ) -> Result<Shape, GeomError> {
        js_make_helix(pitch, height, radius, angle, left)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_thread(
        &self,
        pitch: f64,
        depth: f64,
        height: f64,
        radius: f64,
    ) -> Result<Shape, GeomError> {
        js_make_thread(pitch, depth, height, radius)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_edge(&self, curve: &ferrocad_curves::EdgeCurve) -> Result<Shape, GeomError> {
        let json = edge_curve_to_json(curve)?;
        js_make_edge(&json).map(make_shape).map_err(bridge)
    }

    fn make_face_on_surface(
        &self,
        surface: &ferrocad_geom::SurfaceSpec,
        wires: &[Shape],
    ) -> Result<Shape, GeomError> {
        let surface = surface_spec_to_json(surface);
        let ids: Vec<i32> = wires.iter().map(shape_id).collect::<Result<_, _>>()?;
        js_make_face_on_surface(&surface, &ids_json(&ids))
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_face_on_band(
        &self,
        surface: &ferrocad_geom::SurfaceSpec,
        u1: f64,
        u2: f64,
        v1: f64,
        v2: f64,
    ) -> Result<Shape, GeomError> {
        let surface = surface_spec_to_json(surface);
        js_make_face_on_band(&surface, u1, u2, v1, v2)
            .map(make_shape)
            .map_err(bridge)
    }

    fn bspline_surface_interpolate(
        &self,
        rows: &[Vec<Vector3>],
    ) -> Result<ferrocad_geom::BsplineSurfaceData, GeomError> {
        let json = js_bspline_surface_interpolate(&rows_json(rows)).map_err(bridge)?;
        bspline_surface_data_from_json(&json)
    }

    fn bspline_edit(
        &self,
        curve: &ferrocad_curves::NurbsCurve,
        edit: &ferrocad_geom::BsplineEdit,
    ) -> Result<ferrocad_curves::NurbsCurve, GeomError> {
        let json = js_bspline_edit_curve(&nurbs_curve_to_json(curve), &bspline_edit_to_json(edit))
            .map_err(bridge)?;
        nurbs_curve_from_json(&json)
    }

    fn make_wires(&self, shape: &Shape, op: &str, tolerance: f64) -> Result<Shape, GeomError> {
        js_make_wires(shape_id(shape)?, op, tolerance)
            .map(make_shape)
            .map_err(bridge)
    }

    fn remove_internal_wires(
        &self,
        shape: &Shape,
        minimum_area: f64,
    ) -> Result<(Shape, bool), GeomError> {
        let id = js_remove_internal_wires(shape_id(shape)?, minimum_area).map_err(bridge)?;
        Ok((make_shape(id), true))
    }

    fn reflect_lines(
        &self,
        shape: &Shape,
        view: Vector3,
        position: Vector3,
        up: Vector3,
        edge_type: &str,
        visible: bool,
        on_shape: bool,
    ) -> Result<Shape, GeomError> {
        js_reflect_lines(
            shape_id(shape)?,
            &vec3_json(view),
            &vec3_json(position),
            &vec3_json(up),
            edge_type,
            visible,
            on_shape,
        )
        .map(make_shape)
        .map_err(bridge)
    }

    fn fillet_variable(
        &self,
        shape: &Shape,
        edges: &[Shape],
        start_radii: &[f64],
        end_radii: &[f64],
    ) -> Result<Shape, GeomError> {
        let ids: Vec<i32> = edges.iter().map(shape_id).collect::<Result<_, _>>()?;
        js_fillet_variable(
            shape_id(shape)?,
            &ids_json(&ids),
            &floats_json(start_radii),
            &floats_json(end_radii),
        )
        .map(make_shape)
        .map_err(bridge)
    }

    fn extrude(&self, shape: &Shape, vector: Vector3) -> Result<Shape, GeomError> {
        js_extrude(shape_id(shape)?, &vec3_json(vector))
            .map(make_shape)
            .map_err(bridge)
    }

    fn curve_of(&self, shape: &Shape) -> Result<ferrocad_curves::EdgeCurve, GeomError> {
        let json = js_curve_of(shape_id(shape)?).map_err(bridge)?;
        edge_curve_from_json(&json)
    }

    fn surface_type(&self, shape: &Shape) -> Option<String> {
        let name = js_surface_type(shape_id(shape).ok()?).ok()?;
        if name.is_empty() { None } else { Some(name) }
    }

    fn surface_data(&self, shape: &Shape) -> Option<ferrocad_geom::SurfaceData> {
        let json = js_surface_data(shape_id(shape).ok()?).ok()?;
        if json.is_empty() {
            None
        } else {
            surface_data_from_json(&json).ok()
        }
    }

    fn face_curve_on_surface(
        &self,
        face: &Shape,
        edge: &Shape,
    ) -> Result<Option<ferrocad_geom::Bspline2dData>, GeomError> {
        let json = js_face_curve_on_surface(shape_id(face)?, shape_id(edge)?).map_err(bridge)?;
        if json.is_empty() {
            Ok(None)
        } else {
            pcurve_from_json(&json).map(Some)
        }
    }

    fn make_thickness(
        &self,
        shape: &Shape,
        closing_faces: &[Shape],
        thickness: f64,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        js_make_thickness(
            shape_id(shape)?,
            &ids_of(closing_faces)?,
            thickness,
            tolerance,
        )
        .map(make_shape)
        .map_err(bridge)
    }

    fn make_offset(&self, shape: &Shape, distance: f64, join: i32) -> Result<Shape, GeomError> {
        js_make_offset(shape_id(shape)?, distance, join)
            .map(make_shape)
            .map_err(bridge)
    }

    fn add_wire_to_face(&self, face: &Shape, wire: &Shape) -> Result<Shape, GeomError> {
        js_add_wire_to_face(shape_id(face)?, shape_id(wire)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn defeature(&self, shape: &Shape, faces: &[Shape]) -> Result<Shape, GeomError> {
        js_defeature(shape_id(shape)?, &ids_of(faces)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn project(&self, shape: &Shape, tools: &[Shape]) -> Result<Shape, GeomError> {
        js_project(shape_id(shape)?, &ids_of(tools)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn project_shape(
        &self,
        target: &Shape,
        tool: &Shape,
        direction: Vector3,
        parallel: bool,
    ) -> Result<Shape, GeomError> {
        js_project_shape(
            shape_id(target)?,
            shape_id(tool)?,
            &vec3_json(direction),
            parallel,
        )
        .map(make_shape)
        .map_err(bridge)
    }

    fn make_evolved(
        &self,
        spine: &Shape,
        profile: &Shape,
        join: i32,
        axe_profile: bool,
        solid: bool,
        profile_on_spine: bool,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        js_make_evolved(
            shape_id(spine)?,
            shape_id(profile)?,
            join,
            axe_profile,
            solid,
            profile_on_spine,
            tolerance,
        )
        .map(make_shape)
        .map_err(bridge)
    }

    fn fix_tolerance(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<(), GeomError> {
        js_fix_tolerance(shape_id(shape)?, value, tolerance_kind_name(kind)).map_err(bridge)
    }

    fn limit_tolerance(
        &self,
        shape: &Shape,
        tmin: f64,
        tmax: f64,
        kind: ToleranceKind,
    ) -> Result<bool, GeomError> {
        js_limit_tolerance(shape_id(shape)?, tmin, tmax, tolerance_kind_name(kind)).map_err(bridge)
    }

    fn edge_center_of_curvature_at(&self, edge: &Shape, t: f64) -> Result<Vector3, GeomError> {
        let json = js_edge_center_of_curvature_at(shape_id(edge)?, t).map_err(bridge)?;
        parse_vec3(&json).ok_or_else(|| fail("the bridge returned a malformed vec3"))
    }

    fn make_comp_solid(&self, solids: &[Shape]) -> Result<Shape, GeomError> {
        js_make_comp_solid(&ids_of(solids)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_shell_from_wires(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        js_make_shell_from_wires(&ids_of(wires)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn make_faces(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        js_make_faces(&ids_of(wires)?)
            .map(make_shape)
            .map_err(bridge)
    }

    fn from_iges_bytes(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        js_from_iges_bytes(js_sys::Uint8Array::from(bytes))
            .map(make_shape)
            .map_err(bridge)
    }

    fn null_shape(&self) -> Option<Shape> {
        shape_from_id(js_null_shape().ok()?)
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }
}
