//! Integration test against the real OCCT wasm kernel.
//!
//! Run it with an absolute module path:
//! `OCCT_WASM_MODULE="$PWD/target/kernel/ferrocad_occt_wasm.wasm" cargo test
//! -p ferrocad_occt_wasm_host --test kernel`. Cargo runs integration tests from
//! the package directory, so a workspace-relative `target/...` does not resolve.
//! Set `OCCT_WASM_MANIFEST` as well to load through the verified artifact path.
//! Without the variable the test is skipped, so an ordinary `cargo test` does
//! not need the wasm artifact.
//!
//! The suite is shared with the native backend (`ferrocad_occt`): both run
//! `ferrocad_occt_conformance::run`, so the wasm doorway cannot quietly support
//! less than it claims.

use ferrocad_geom::{ElementKind, FailureKind, GeometryBackend};
use ferrocad_occt_conformance::bench::run_bench;
use ferrocad_occt_conformance::run;
use ferrocad_occt_wasm_abi as abi;
use ferrocad_occt_wasm_host::{HostError, OcctWasmBackend};
use ferrocad_types::Vector3;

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
    "center_of_mass",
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

/// Tier-2 cases the wasm doorway must keep.
///
/// This is a floor, not a ceiling: the suite may report more cases as passing,
/// and `assert_baseline` allows that. Remove a name only when a case is
/// deliberately dropped from the wasm surface — never to hide a regression.
///
/// Measured 2026-12-06 against the 8.0.2 artifact: 18 of 18. The typed guest
/// error keeps each refusal's operation, so the `MayRefuse` cases (F-02…F-05,
/// S-01, S-03, N-02) arrive as `Refused` rather than `FAIL`. See §8.7 of
/// `docs/project/record/tasks/brep-kernel-benchmark.md`.
const BENCH_BASELINE: &[&str] = &[
    "B-01", "B-02", "B-03", "B-04", "B-05", "B-06", "F-01", "F-02", "F-03", "F-04", "F-05", "S-01",
    "S-02", "S-03", "N-01", "N-02", "N-03", "N-04",
];

#[test]
fn bench_slice() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the tier-2 benchmark");
        return;
    };
    let report = run_bench(&backend);
    println!("{}", report.render());
    report.assert_baseline("wasm OCCT tier 2", BENCH_BASELINE);
}

/// A face's centre of mass is a *surface* property. The trait default falls
/// back to `mass_properties`, whose volume regime puts a planar face's centre
/// at the origin; the doorway must forward the shape-aware method instead.
#[test]
fn face_center_of_mass_uses_the_surface_regime() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the face centre test");
        return;
    };
    let cube = backend.make_box(10.0, 10.0, 10.0).expect("make_box");
    let faces = backend.elements(&cube, ElementKind::Face);
    let top = faces
        .into_iter()
        .find(|face| {
            backend
                .planar_normal(&face.shape)
                .is_some_and(|normal| normal.z > 0.9)
        })
        .expect("the cube has a +Z face");
    let centre = backend
        .center_of_mass(&top.shape)
        .expect("the face has a centre");
    assert!((centre.x - 5.0).abs() < 1e-6, "centre.x = {}", centre.x);
    assert!((centre.y - 5.0).abs() < 1e-6, "centre.y = {}", centre.y);
    assert!((centre.z - 10.0).abs() < 1e-6, "centre.z = {}", centre.z);
}

/// A kernel refusal must arrive as a typed `Kernel` error with the operation
/// intact; otherwise a `MayRefuse` benchmark case cannot tell a refusal from a
/// wrong answer.
#[test]
fn a_refused_fillet_keeps_its_operation_over_the_wire() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the typed fillet test");
        return;
    };
    let cube = backend.make_box(10.0, 10.0, 10.0).expect("make_box");
    let edge = backend
        .elements(&cube, ElementKind::Edge)
        .into_iter()
        .next()
        .expect("the cube has an edge");
    let error = backend
        .fillet(&cube, &[edge], 1.0e6)
        .expect_err("an impossible fillet is an error, not a crash");
    match backend.classify(&error) {
        FailureKind::Kernel { operation, .. } => assert_eq!(operation, "fillet"),
        other => panic!("expected a kernel refusal, got {other}"),
    }
}

/// The curvature pre-check is a domain refusal, not a kernel failure.
#[test]
fn a_curvature_refusal_is_invalid_over_the_wire() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the typed thickness test");
        return;
    };
    let cylinder = backend
        .make_cylinder(
            5.0,
            10.0,
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
        )
        .expect("make_cylinder");
    let error = backend
        .make_thickness(&cylinder, &[], -6.0, 1.0e-3)
        .expect_err("an offset past the cylinder radius is refused");
    match backend.classify(&error) {
        FailureKind::Invalid { message, .. } => {
            assert!(
                message.contains("curvature"),
                "unexpected message: {message}"
            )
        }
        other => panic!("expected a domain refusal, got {other}"),
    }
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
