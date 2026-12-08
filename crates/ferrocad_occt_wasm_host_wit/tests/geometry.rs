//! Slice 1 parity: the generic `WasmGeometryHost` against the raw ABI host, on
//! the same wasm OCCT build, plus the `FailureKind` error mapping and the
//! lifecycle guards.
//!
//! The WIT column is `ferrocad_geom_wasm_host::WasmGeometryHost` driven through
//! `GeometryBackend`, so this suite validates the host the product would use,
//! not a parallel copy.
//!
//! These need the two artifacts (build them with
//! `sh crates/ferrocad_occt_wasm_host_wit/build.sh` and `build-geometry.sh`).
//! Run with `FERROCAD_GEOMETRY_WASM=1`; without it the tests skip, because the
//! 31 MB modules take minutes to Cranelift-compile.
#![cfg(feature = "component-model")]

use std::path::PathBuf;
use std::sync::OnceLock;

use ferrocad_geom::{
    Capabilities, ElementKind, ElementRef, GeometryBackend,
    TessellationOptions as GeomTessellationOptions,
};
use ferrocad_geom_wasm_host::geometry::InvalidReason;
use ferrocad_geom_wasm_host::{Error as HostError, GuestError, WasmGeometryHost};
use ferrocad_occt_wasm_abi as abi;
use ferrocad_occt_wasm_host_wit::RawKernel;
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};
use wasmtime::component::Component;

fn artifact_bytes(name: &str) -> Option<Vec<u8>> {
    // The OCCT modules take minutes to Cranelift-compile, so routine
    // `cargo test` skips unless this is set explicitly.
    if std::env::var("FERROCAD_GEOMETRY_WASM").is_err() {
        return None;
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target")
        .join(name);
    std::fs::read(path).ok()
}

fn raw() -> Option<RawKernel> {
    artifact_bytes("ferrocad_occt_wasm_wit.raw.wasm")
        .map(|bytes| RawKernel::from_bytes(&bytes).expect("load the raw kernel"))
}

/// Compile the component once for the whole test binary. Each host still gets
/// its own instance/store; only the expensive Cranelift compile is shared.
fn compiled() -> Option<&'static (wasmtime::Engine, Component)> {
    static COMPILED: OnceLock<Option<(wasmtime::Engine, Component)>> = OnceLock::new();
    COMPILED
        .get_or_init(|| {
            let bytes = artifact_bytes("ferrocad_geometry.component.wasm")?;
            let engine = WasmGeometryHost::engine().ok()?;
            let component = Component::from_binary(&engine, &bytes).ok()?;
            Some((engine, component))
        })
        .as_ref()
}

fn geometry() -> Option<WasmGeometryHost> {
    compiled().map(|(engine, component)| {
        WasmGeometryHost::from_component(engine.clone(), component.clone())
    })
}

fn options() -> GeomTessellationOptions {
    GeomTessellationOptions {
        linear_deflection: Some(0.2),
        angular_deflection: 0.5,
        relative: false,
    }
}

/// A real placement (90° about Z plus a translation), so the parity check
/// exercises the rotation path rather than a no-op identity.
fn placement() -> Placement {
    Placement::new(
        Vector3::new(1.0, 2.0, 3.0),
        Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), std::f64::consts::FRAC_PI_2),
    )
}

fn placement_wire() -> abi::PlacementWire {
    abi::PlacementWire::from_placement(&placement())
}

#[test]
fn geometry_parity_with_raw() {
    let (Some(mut raw), Some(wit)) = (raw(), geometry()) else {
        eprintln!(
            "skipping: build target/ferrocad_occt_wasm_wit.raw.wasm and \
             target/ferrocad_geometry.component.wasm"
        );
        return;
    };

    let raw_box = raw.make_box(10.0, 10.0, 10.0).expect("raw make_box");
    let wit_box = wit.make_box(10.0, 10.0, 10.0).expect("wit make_box");

    // tessellate: the kernel's encode_tessellation body, byte-identical.
    let raw_mesh = raw.tessellate(raw_box, 0.2, 0.5, false).expect("raw tess");
    let wit_mesh = wit.tessellate(&wit_box, &options()).expect("wit tess");
    assert_eq!(raw_mesh.0, wit_mesh, "tessellation body");

    // BRep bytes.
    let raw_brep = raw.save_shape(raw_box).expect("raw save").0;
    let wit_brep = wit.save_shape(&wit_box);
    assert_eq!(raw_brep, wit_brep, "BRep bytes");

    // bounds.
    let raw_bounds = raw.exchange::<abi::Bounds>(&raw_box).expect("raw bounds");
    let wit_bounds = wit.bounds(&wit_box);
    match (raw_bounds, wit_bounds) {
        (Some(r), Some((min, max))) => {
            assert!((r.max[0] - max.x).abs() < 1e-9);
            assert!((r.max[1] - max.y).abs() < 1e-9);
            assert!((r.max[2] - max.z).abs() < 1e-9);
            assert!((r.min[0] - min.x).abs() < 1e-9);
            assert!((r.min[1] - min.y).abs() < 1e-9);
            assert!((r.min[2] - min.z).abs() < 1e-9);
        }
        (None, None) => {}
        _ => panic!("bounds presence differs"),
    }

    // mass properties and tolerance.
    let raw_mass = raw
        .exchange::<abi::MassProperties>(&raw_box)
        .expect("raw mass");
    let wit_mass = wit.mass_properties(&wit_box);
    match (raw_mass, wit_mass) {
        (Some(r), Some(w)) => {
            assert!((r.volume - w.volume).abs() < 1e-6);
            assert!((r.area - w.area).abs() < 1e-6);
            assert!((r.length - w.length).abs() < 1e-6);
        }
        (None, None) => {}
        _ => panic!("mass presence differs"),
    }
    let raw_tolerance = raw
        .exchange::<abi::ShapeTolerance>(&raw_box)
        .expect("raw tolerance");
    let wit_tolerance = wit.shape_tolerance(&wit_box).expect("wit tolerance");
    assert!((raw_tolerance - wit_tolerance).abs() < 1e-12);

    // elements (names), resolve, degeneracy.
    let raw_edges: Vec<String> = raw
        .exchange::<abi::Elements>(&abi::ElementsRequest {
            shape: raw_box.id,
            kind: 4, // Edge
        })
        .expect("raw elements")
        .into_iter()
        .map(|element| element.name)
        .collect();
    let wit_edge_refs = wit.elements(&wit_box, ElementKind::Edge);
    let wit_edges: Vec<String> = wit_edge_refs.iter().map(|edge| edge.name.clone()).collect();
    assert_eq!(raw_edges, wit_edges, "edge names");

    let raw_edge = raw
        .exchange::<abi::Resolve>(&abi::ResolveRequest {
            shape: raw_box.id,
            name: "Edge1".to_string(),
        })
        .expect("raw resolve");
    let wit_edge = wit.resolve(&wit_box, "Edge1");
    assert_eq!(raw_edge.is_some(), wit_edge.is_some(), "resolve presence");
    if let Some(raw_edge) = raw_edge {
        let raw_degenerate = raw
            .exchange::<abi::IsDegenerate>(&raw_edge)
            .expect("raw degenerate");
        let wit_degenerate = wit
            .is_degenerate(wit_edge.as_ref().expect("wit edge"))
            .expect("wit degenerate");
        assert_eq!(raw_degenerate, wit_degenerate, "edge degeneracy");
    }

    // fillet and fuse: compare the serialized result.
    let raw_fillet = raw
        .fillet(raw_box, vec!["Edge1".to_string()], 1.0)
        .expect("raw fillet");
    let wit_edge_ref = wit_edge_refs
        .into_iter()
        .find(|edge| edge.name == "Edge1")
        .expect("Edge1");
    let wit_fillet = wit
        .fillet(&wit_box, &[wit_edge_ref.clone()], 1.0)
        .expect("wit fillet");
    assert_eq!(
        raw.save_shape(raw_fillet).expect("raw save fillet").0,
        wit.save_shape(&wit_fillet.shape),
        "fillet BRep"
    );

    let raw_a = raw.make_box(10.0, 10.0, 10.0).expect("raw a");
    let raw_b = raw.make_box(5.0, 5.0, 5.0).expect("raw b");
    let raw_fused = raw.fuse(raw_a, raw_b, 1e-6).expect("raw fuse");
    let wit_a = wit.make_box(10.0, 10.0, 10.0).expect("wit a");
    let wit_b = wit.make_box(5.0, 5.0, 5.0).expect("wit b");
    let wit_fused = wit.fuse(&wit_a, &wit_b, 1e-6).expect("wit fuse");
    assert_eq!(
        raw.save_shape(raw_fused).expect("raw save fuse").0,
        wit.save_shape(&wit_fused.shape),
        "fuse BRep"
    );

    let raw_cut = raw
        .exchange::<abi::Cut>(&abi::BinaryRequest {
            a: raw_a.id,
            b: raw_b.id,
            tolerance: 0.0,
        })
        .expect("raw cut");
    let wit_cut = wit.cut(&wit_a, &wit_b, 0.0).expect("wit cut");
    assert_eq!(
        raw.save_shape(raw_cut).expect("raw save cut").0,
        wit.save_shape(&wit_cut.shape),
        "cut BRep"
    );

    // place / moved / transform_geometry at identity: geometry unchanged.
    let raw_placed = raw
        .exchange::<abi::Place>(&abi::PlaceRequest {
            shape: raw_box.id,
            placement: placement_wire(),
        })
        .expect("raw place");
    let wit_placed = wit.place(&wit_box, &placement()).expect("wit place");
    assert_eq!(
        raw.save_shape(raw_placed).expect("raw save place").0,
        wit.save_shape(&wit_placed),
        "place BRep"
    );

    let raw_moved = raw
        .exchange::<abi::Relocate>(&abi::PlaceRequest {
            shape: raw_box.id,
            placement: placement_wire(),
        })
        .expect("raw relocate");
    let wit_moved = wit.moved(&wit_box, &placement()).expect("wit moved");
    assert_eq!(
        raw.save_shape(raw_moved).expect("raw save moved").0,
        wit.save_shape(&wit_moved),
        "moved BRep"
    );

    let raw_transformed = raw
        .exchange::<abi::TransformGeometry>(&abi::TransformGeometryRequest {
            shape: raw_box.id,
            matrix: Matrix4::identity().m,
            copy: true,
        })
        .expect("raw transform_geometry");
    let wit_transformed = wit
        .transform_geometry(&wit_box, &Matrix4::identity(), true)
        .expect("wit transform_geometry");
    assert_eq!(
        raw.save_shape(raw_transformed)
            .expect("raw save transform")
            .0,
        wit.save_shape(&wit_transformed),
        "transform_geometry BRep"
    );

    // load-shape round trip: both rehydrate the saved box identically.
    let raw_loaded = raw
        .exchange::<abi::LoadShape>(&abi::RawBytes(wit_brep.clone()))
        .expect("raw load");
    let wit_loaded = wit.load_shape(&raw_brep).expect("wit load");
    assert_eq!(
        raw.tessellate(raw_loaded, 0.2, 0.5, false)
            .expect("raw tess loaded")
            .0
            .triangles,
        wit.tessellate(&wit_loaded, &options())
            .expect("wit tess loaded")
            .triangles,
        "load-shape triangle count"
    );

    // The guest advertises all five, and the WIT world now wires them all.
    let capabilities = wit.capabilities();
    assert!(capabilities.contains(Capabilities::BOOLEANS));
    assert!(capabilities.contains(Capabilities::FILLET));
    assert!(capabilities.contains(Capabilities::CHAMFER));
    assert!(capabilities.contains(Capabilities::TESSELLATION));
    assert!(capabilities.contains(Capabilities::TOPOLOGY));

    for id in [
        raw_box,
        raw_fillet,
        raw_a,
        raw_b,
        raw_fused,
        raw_cut,
        raw_placed,
        raw_moved,
        raw_transformed,
        raw_loaded,
    ] {
        let _ = raw.drop_shape(id);
    }
    // The WIT `Shape` values are RAII: their leases queue on drop and are
    // released when the host is dropped; no explicit `drop_shape` is needed.
}

fn kind_code(kind: ElementKind) -> u8 {
    match kind {
        ElementKind::Solid => 0,
        ElementKind::Shell => 1,
        ElementKind::Face => 2,
        ElementKind::Wire => 3,
        ElementKind::Edge => 4,
        ElementKind::Vertex => 5,
    }
}

#[test]
fn slice2_queries_match_the_raw_abi() {
    let (Some(mut raw), Some(wit)) = (raw(), geometry()) else {
        eprintln!(
            "skipping: build target/ferrocad_occt_wasm_wit.raw.wasm and \
             target/ferrocad_geometry.component.wasm"
        );
        return;
    };

    let raw_box = raw.make_box(10.0, 10.0, 10.0).expect("raw make_box");
    let wit_box = wit.make_box(10.0, 10.0, 10.0).expect("wit make_box");

    // `shape_hash` is TShape identity, and the raw and WIT boxes are separate
    // OCCT shapes, so the values are not comparable across the lanes. Assert
    // each is nonzero and stable on its own handle.
    let raw_hash = raw.exchange::<abi::ShapeHash>(&raw_box).expect("raw hash");
    let wit_hash = wit.shape_hash(&wit_box).expect("wit hash");
    assert_ne!(raw_hash, 0, "raw hash");
    assert_ne!(wit_hash, 0, "wit hash");
    assert_eq!(
        wit.shape_hash(&wit_box).expect("wit hash again"),
        wit_hash,
        "hash is stable for one handle"
    );
    assert_eq!(
        raw.exchange::<abi::IsValid>(&raw_box).expect("raw valid"),
        wit.is_valid(&wit_box),
        "validity"
    );

    let raw_kind = raw
        .exchange::<abi::ElementKind>(&raw_box)
        .expect("raw element kind")
        .map(|kind| kind.0);
    let wit_kind = wit.element_kind(&wit_box).map(kind_code);
    assert_eq!(raw_kind, wit_kind, "element kind");

    for (kind_name, kind) in [("Face", ElementKind::Face), ("Edge", ElementKind::Edge)] {
        let raw_count = raw
            .exchange::<abi::CountSubShapes>(&abi::SubShapeCountRequest {
                shape: raw_box.id,
                kind: kind_name.to_string(),
            })
            .expect("raw count");
        let wit_count = wit
            .count_sub_shapes(&wit_box, kind_name)
            .expect("wit count") as u64;
        assert_eq!(raw_count, wit_count, "{kind_name} count");

        let names = wit.elements(&wit_box, kind);
        let children = wit.sub_shapes(&wit_box, kind).expect("fanout");
        assert_eq!(names.len(), children.len(), "{kind_name} name/fanout count");
        assert_eq!(
            raw_count,
            children.len() as u64,
            "{kind_name} raw/fanout count"
        );
    }

    let _ = raw.drop_shape(raw_box);
}

#[test]
fn failure_kind_mapping() {
    let Some(wit) = geometry() else {
        eprintln!("skipping: build target/ferrocad_geometry.component.wasm");
        return;
    };

    let shape = wit.make_box(10.0, 10.0, 10.0).expect("make_box");
    let edge = wit
        .elements(&shape, ElementKind::Edge)
        .into_iter()
        .next()
        .expect("an edge");

    fn invalid_reason(error: &ferrocad_geom::GeomError) -> Option<&InvalidReason> {
        match error.downcast_ref::<HostError>() {
            Some(HostError::Guest(GuestError::Invalid(invalid))) => Some(&invalid.reason),
            _ => None,
        }
    }

    // Guest-detected: an edge name that is not on the shape.
    let missing = ElementRef {
        shape: edge.shape.clone(),
        name: "NoSuchEdge".to_string(),
    };
    let error = wit
        .fillet(&shape, &[missing], 1.0)
        .expect_err("unknown edge is an error");
    assert_eq!(
        invalid_reason(&error),
        Some(&InvalidReason::EdgeNotOnShape),
        "expected EdgeNotOnShape"
    );

    // Backend-validated: a non-positive radius.
    let error = wit
        .fillet(&shape, &[edge.clone()], -1.0)
        .expect_err("negative radius is an error");
    assert_eq!(
        invalid_reason(&error),
        Some(&InvalidReason::NonPositiveValue),
        "expected NonPositiveValue"
    );

    // Backend-validated: no edges.
    let error = wit
        .fillet(&shape, &[], 1.0)
        .expect_err("empty selection is an error");
    assert_eq!(
        invalid_reason(&error),
        Some(&InvalidReason::EmptySelection),
        "expected EmptySelection"
    );

    // `UnresolvableElement` (the guest's name-based `is-edge-degenerate` path)
    // is not reachable through `GeometryBackend::is_degenerate`, which takes a
    // resolved handle; the mapping itself is unchanged in the guest.

    // Guest-detected: invalid BRep bytes. The trait's `load_shape` is
    // `Option`-shaped, so the reason is swallowed; `None` is the contract.
    assert!(
        wit.load_shape(&[0, 1, 2, 3]).is_none(),
        "bad BRep is rejected"
    );
}

#[test]
fn lifecycle_guards() {
    let (Some(first), Some(second)) = (geometry(), geometry()) else {
        eprintln!("skipping: build target/ferrocad_geometry.component.wasm");
        return;
    };
    let shape = first.make_box(10.0, 10.0, 10.0).expect("make_box");

    // Same generation, different token: WrongHost, not StaleShape.
    assert!(matches!(second.validate(&shape), Err(HostError::WrongHost)));
    assert!(second.bounds(&shape).is_none());

    // The owning host still accepts it and serves afterwards.
    assert!(first.validate(&shape).is_ok());
    assert!(first.bounds(&shape).is_some());
    let fresh = first.make_box(1.0, 1.0, 1.0).expect("fresh");
    assert!(first.bounds(&fresh).is_some());
}

/// The shared `GeometryBackend` conformance suite, driven through the WIT
/// component host (`ferrocad_geom_wasm_host::WasmGeometryHost`), so the WIT
/// doorway is measured by the same 129 checks as native and the raw wasm ABI.
///
/// The `ferrocad:geometry` world wires a subset of the trait today
/// (BOOLEANS/FILLET/TESSELLATION/TOPOLOGY); `WasmGeometryHost` leaves every
/// other method on its `UnsupportedOperation` default, so the suite's
/// `unsupported` list *is* the WIT surface gap. The baseline pins the checks
/// that must keep passing; grow it as WIT ops land.
const WIT_BASELINE: &[&str] = &[
    "make_box",
    "elements",
    "tessellate",
    "fuse",
    "cut",
    "fillet",
    "resolve",
    "place",
    "save_shape",
    "load_shape",
    "bounds",
    "mass_properties",
    "center_of_mass",
    // BEGIN GENERATED: wit-baseline (tools/gen_geometry_wit.py)
    "static_moments",
    "inertia_matrix",
    "principal_properties",
    "shape_type",
    "orientation",
    "relocate",
    "transform",
    "general_transform",
    "sew",
    "reversed",
    "edge_first_vertex",
    "edge_last_vertex",
    "outer_wire",
    "clean",
    "refine",
    "children",
    "vertex_point",
    "line_direction",
    "planar_normal",
    "optimal_bounds",
    "edge_parameter_range",
    "face_parameter_range",
    "surface_bounds",
    "surface_periodicity",
    "face_is_part_of_domain",
    "edge_value_at",
    "edge_derivative_at",
    "edge_curvature_at",
    "edge_parameter_by_length",
    "edge_discretize",
    "face_value_at",
    "face_curvature_at",
    "face_derivative_at",
    "face_uv_nodes",
    "surface_normal",
    "surface_parameter",
    "surface_curvature",
    "global_tolerance",
    "is_closed",
    "is_equal",
    "is_partner",
    "dist_to_shape",
    "to_nurbs",
    "complement",
    "shell_free_edges",
    "face_validate",
    "fix_shape",
    "connect_edges_to_wires",
    "split_edge",
    "with_orientation",
    "section",
    "slice",
    "is_seam",
    "is_inside",
    "face_normal_at",
    "brep_string",
    "dump_string",
    "brep_binary",
    "step_bytes",
    "iges_bytes",
    "stl_bytes",
    "tolerance_in",
    "tolerance_over",
    "child_shapes_of_type",
    "common",
    "chamfer",
    "revolve",
    "general_fuse",
    "make_compound",
    "from_step_bytes",
    "from_brep_string",
    "from_brep_binary",
    "ancestors",
    "continuity",
    "make_sphere",
    "make_cylinder",
    "make_cone",
    "make_vertex",
    // END GENERATED: wit-baseline
    "element_kind",
    "count_sub_shapes",
    "is_valid",
    "same_shape",
    "is_degenerate",
    "is_infinite",
    "shape_tolerance",
    "shape_hash",
    "transform_geometry",
    "copy_shape",
    // Hand-wired DTO ops (not in the generator's op table).
    "make_edge",
    "curve_of",
    "surface_type",
    "surface_data",
    "make_face_on_surface",
    "make_face_on_band",
    "face_curve_on_surface",
    "bspline_surface_interpolate",
    "bspline_edit",
    "make_wire",
    "make_face",
    "make_shell",
    "make_solid",
    "make_wires",
    "remove_internal_wires",
    "make_loft",
    "make_ruled_surface",
    "make_pipe",
    "make_filled_face",
    "make_bspline_edge",
    "make_bspline_poles",
    "bspline_surface_face",
    "make_shape_from_mesh",
    "reflect_lines",
    "make_helix",
    "make_thread",
    "fillet_variable",
    "extrude",
    // Slice 2: the live methods that were outside the WIT surface. `make_evolved`
    // is wired too but has no check yet: native OCCT 8.0.1 aborts on it.
    "make_offset",
    "make_thickness",
    "make_faces",
    "make_comp_solid",
    "make_shell_from_wires",
    "add_wire_to_face",
    "defeature",
    "project",
    "project_shape",
    "null_shape",
    "limit_tolerance",
    "fix_tolerance",
    "edge_center_of_curvature_at",
];

#[test]
fn wit_desktop_conformance() {
    let Some(host) = geometry() else {
        eprintln!("skipping: build target/ferrocad_geometry.component.wasm");
        return;
    };
    let report = ferrocad_occt_conformance::run(&host);
    println!("{}", report.render());
    report.assert_baseline("wit desktop", WIT_BASELINE);
}

#[test]
fn a_solid_view_enumerates_its_faces() {
    let Some(host) = geometry() else {
        eprintln!("skipping: build target/ferrocad_geometry.component.wasm");
        return;
    };
    let block = host.make_box(10.0, 10.0, 10.0).expect("make_box");
    let solids = host.elements(&block, ElementKind::Solid);
    assert_eq!(solids.len(), 1, "one solid in the box");
    let faces = host.elements(&solids[0].shape, ElementKind::Face);
    assert_eq!(faces.len(), 6, "the solid view enumerates all six faces");
    assert!(
        host.center_of_mass(&faces[0].shape).is_some(),
        "a face view has a centroid"
    );
    assert!(
        host.planar_normal(&faces[0].shape).is_some(),
        "a face view has a normal"
    );
}

/// Tier 2 over the component doorway: the same 18-case chain benchmark as native
/// and the raw host. This is the door the shell is moving to, so it is pinned
/// here too; a case that cannot yet reach its expectation over WIT stays out of
/// the baseline until the surface gap is closed, and the baseline may only grow.
const WIT_BENCH_BASELINE: &[&str] = &[
    "B-01", "B-02", "B-03", "B-04", "B-05", "B-06", "F-01", "F-02", "F-03", "F-04", "F-05", "S-01",
    "S-02", "S-03", "N-01", "N-02", "N-03", "N-04",
];

#[test]
fn wit_desktop_tier_two_conformance() {
    let Some(host) = geometry() else {
        eprintln!("skipping: build target/ferrocad_geometry.component.wasm");
        return;
    };
    let report = ferrocad_occt_conformance::bench::run_bench(&host);
    println!("{}", report.render());
    report.assert_baseline("wit desktop tier 2", WIT_BENCH_BASELINE);
}
