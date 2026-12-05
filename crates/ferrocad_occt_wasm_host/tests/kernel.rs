//! Integration test against the real OCCT wasm kernel.
//!
//! Run it with `OCCT_WASM_MODULE=target/kernel/ferrocad_occt_wasm.wasm`.
//! Set `OCCT_WASM_MANIFEST` as well to load through the verified artifact path.
//! Without the variable the test is skipped, so an ordinary `cargo test` does
//! not need the wasm artifact.
//!
//! The suite is shared with the native backend (`ferrocad_occt`): both run
//! `ferrocad_occt_conformance::run`, so the wasm doorway cannot quietly support
//! less than it claims.

use ferrocad_geom::GeometryBackend;
use ferrocad_occt_conformance::run;
use ferrocad_occt_wasm_abi as abi;
use ferrocad_occt_wasm_host::{HostError, OcctWasmBackend};

fn backend() -> Option<OcctWasmBackend> {
    let wasm = std::env::var("OCCT_WASM_MODULE").ok()?;
    match std::env::var("OCCT_WASM_MANIFEST") {
        Ok(manifest) => Some(
            OcctWasmBackend::from_verified_path(manifest, wasm).expect("verified OCCT wasm kernel"),
        ),
        Err(_) => Some(OcctWasmBackend::from_path(wasm).expect("load the OCCT wasm kernel")),
    }
}

/// Ops the wasm doorway implements today.
///
/// This is a **floor**, not a ceiling: the suite may report more as supported,
/// and `assert_baseline` allows that. Remove a name only when an op is
/// deliberately dropped from the wire — never to make a regression pass.
const BASELINE: &[&str] = &[
    "make_box",
    "elements",
    "tessellate",
    "fuse",
    "cut",
    "fillet",
    "resolve",
    "place",
    "relocate",
    "transform",
    "save_shape",
    "load_shape",
    "step_bytes",
    "from_step_bytes",
    "iges_bytes",
    "mass_properties",
    "bounds",
    "static_moments",
    "inertia_matrix",
    "optimal_bounds",
    "element_kind",
    "is_degenerate",
    "is_closed",
    "is_seam",
    "is_infinite",
    "shape_tolerance",
    "edge_parameter_range",
    "face_parameter_range",
    "line_direction",
    "edge_value_at",
    "edge_derivative_at",
    "edge_curvature_at",
    "edge_parameter_by_length",
    "edge_discretize",
    "edge_first_vertex",
    "edge_last_vertex",
    "face_value_at",
    "face_normal_at",
    "face_curvature_at",
    "face_derivative_at",
    "face_uv_nodes",
    "surface_normal",
    "surface_parameter",
    "surface_bounds",
    "surface_curvature",
    "surface_periodicity",
    "face_is_part_of_domain",
    "shape_hash",
    "outer_wire",
    "children",
    "count_sub_shapes",
    "clean",
    "reversed",
    "make_sphere",
    "make_cylinder",
    "make_cone",
    "make_vertex",
    "make_compound",
    "make_edge",
    "make_wire",
    "make_face",
    "make_shell",
    "make_solid",
    "sew",
    "connect_edges_to_wires",
    "make_wires",
    "transform_geometry",
    "general_transform",
    "fix_shape",
    "section",
    "complement",
    "remove_internal_wires",
    "split_edge",
    "with_orientation",
    "slice",
    "make_loft",
    "make_ruled_surface",
    "make_pipe",
    "make_filled_face",
    "dump_string",
    "from_brep_string",
    "brep_binary",
    "from_brep_binary",
    "stl_bytes",
    "dist_to_shape",
    "global_tolerance",
    "tolerance_in",
    "tolerance_over",
    "shell_free_edges",
    "is_inside",
    "is_partner",
    "make_bspline_edge",
    "make_bspline_poles",
    "to_nurbs",
    "bspline_surface_interpolate",
    "bspline_surface_face",
    "face_curve_on_surface",
    "face_validate",
    "bspline_edit",
    "revolve",
    "chamfer",
    "child_shapes_of_type",
    "general_fuse",
    "make_shape_from_mesh",
    "ancestors",
    "continuity",
    "reflect_lines",
    "make_helix",
    "make_thread",
    "fillet_variable",
    "make_face_on_surface",
    "make_face_on_band",
    "common",
    "is_equal",
    "is_valid",
    "same_shape",
    "refine",
    "vertex_point",
    "extrude",
    "shape_type",
    "orientation",
    "surface_type",
    "brep_string",
    "principal_properties",
    "surface_data",
    "planar_normal",
    "curve_of",
];

#[test]
fn conformance_slice() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the kernel conformance test");
        return;
    };
    let report = run(&backend);
    println!("{}", report.render());
    report.assert_baseline("wasm OCCT", BASELINE);
}

#[test]
fn an_unknown_opcode_is_unsupported_not_a_trap() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the unknown-opcode test");
        return;
    };
    let error = backend
        .invoke_raw(u32::MAX, b"")
        .expect_err("an unregistered opcode must not succeed");
    assert!(
        error
            .downcast_ref::<ferrocad_geom::UnsupportedOperation>()
            .is_some(),
        "expected UnsupportedOperation, got {error}"
    );
    // The worker survived: the next call still works (no trap, no poisoning).
    assert!(backend.make_box(1.0, 1.0, 1.0).is_ok());
}

/// `Drop` cannot report a failure, so a wire mismatch on `DropShape` would never
/// fail a normal geometry test. This pins the round trip against the real guest.
#[test]
fn drop_shape_actually_frees_the_guest_entry() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the DropShape test");
        return;
    };

    // A shape id straight off the wire, with no leased handle to drop for us.
    let id: abi::ShapeId = backend
        .exchange::<abi::MakeBox>(&abi::MakeBoxRequest {
            length: 10.0,
            width: 10.0,
            height: 10.0,
        })
        .expect("make_box");

    // Must succeed with an empty body, not WireError("trailing bytes").
    backend.exchange::<abi::DropShape>(&id).expect("drop_shape");

    // The id is gone: the guest now reports an unknown shape.
    let error = backend
        .exchange::<abi::Bounds>(&id)
        .expect_err("bounds on a dropped id must fail");
    assert!(
        matches!(error, HostError::Kernel(_)),
        "expected a kernel error, got {error:?}"
    );
}
