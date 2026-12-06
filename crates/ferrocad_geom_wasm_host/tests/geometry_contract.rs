//! The `GeometryBackend` contract, over the fast geometry fixture.
//!
//! The fixture is a few KB and implements `ferrocad:geometry` with fake shapes,
//! so this is the routine check that the generic host wires the Slice 1 WIT
//! surface, masks capabilities, leaves unwired ops on `UnsupportedOperation`,
//! retires on a trap, and defers drops without deadlocking or crossing a
//! generation.
#![cfg(feature = "component-model")]

use std::sync::Arc;
use std::time::Duration;

use ferrocad_geom::{
    Capabilities, ElementKind, GeometryBackend, Shape, TessellationOptions, UnsupportedOperation,
};
use ferrocad_geom_wasm_host::{Error as HostError, WasmGeometryHost};
use ferrocad_types::{Matrix4, Placement, Vector3};

/// Checked in by `fixtures/geometry/build.sh`; a missing file is a compile error.
const GEOMETRY: &[u8] = include_bytes!("../fixtures/geometry/geometry.component.wasm");

fn host() -> WasmGeometryHost {
    WasmGeometryHost::from_bytes(GEOMETRY).expect("load the geometry fixture")
}

fn unsupported_name(error: &ferrocad_geom::GeomError) -> Option<&'static str> {
    error
        .downcast_ref::<UnsupportedOperation>()
        .map(|error| error.0)
}

/// The fixture's save body is `[1, 2, 3, live_count]`. Returns the live count.
fn assert_saved(host: &WasmGeometryHost, shape: &Shape) -> u8 {
    let saved = host.save_shape(shape);
    assert_eq!(
        saved.len(),
        4,
        "expected the fixture save body, got {saved:?}"
    );
    assert_eq!(&saved[..3], &[1, 2, 3]);
    saved[3]
}

#[test]
fn capabilities_are_intersected_with_the_wired_surface() {
    let host = host();
    let capabilities = host.capabilities();

    // The fixture advertises all five; the host keeps only what the WIT wires,
    // and the WIT world now wires chamfering too.
    assert!(capabilities.contains(Capabilities::BOOLEANS));
    assert!(capabilities.contains(Capabilities::FILLET));
    assert!(capabilities.contains(Capabilities::CHAMFER));
    assert!(capabilities.contains(Capabilities::TESSELLATION));
    assert!(capabilities.contains(Capabilities::TOPOLOGY));
}

#[test]
fn unwired_ops_answer_unsupported() {
    let host = host();
    let a = host.make_box(1.0, 1.0, 1.0).expect("make_box");

    // `defeature` is wired now; `remove_shapes` is still off the WIT surface.
    let error = host
        .remove_shapes(&a, &[])
        .expect_err("no remove_shapes on the WIT surface");
    assert_eq!(unsupported_name(&error), Some("remove_shapes"));
}

#[test]
fn wired_ops_round_trip_through_the_trait() {
    let host = host();
    let a = host.make_box(2.0, 3.0, 4.0).expect("make_box");
    let b = host.make_box(1.0, 1.0, 1.0).expect("make_box");

    assert!(host.bounds(&a).is_some(), "bounds");
    assert_eq!(host.mass_properties(&a).expect("mass").volume, 24.0);
    assert_eq!(host.shape_tolerance(&a).expect("tolerance"), 1.0e-7);

    let fused = host.fuse(&a, &b, 0.0).expect("fuse");
    assert_eq!(assert_saved(&host, &fused.shape), 3);
    let cut = host.cut(&a, &b, 0.0).expect("cut");
    assert_saved(&host, &cut.shape);

    let edges = host.elements(&a, ElementKind::Edge);
    assert_eq!(edges.len(), 1, "one Edge");
    assert_eq!(edges[0].name, "Edge1");
    assert!(!host.is_degenerate(&edges[0].shape).expect("degeneracy"));

    let filleted = host.fillet(&a, &edges, 0.5).expect("fillet");
    assert_saved(&host, &filleted.shape);

    let placed = host.place(&a, &Placement::identity()).expect("place");
    assert_saved(&host, &placed);
    let moved = host.moved(&a, &Placement::identity()).expect("moved");
    assert_saved(&host, &moved);
    let transformed = host
        .transform_geometry(&a, &Matrix4::identity(), true)
        .expect("transform_geometry");
    assert_saved(&host, &transformed);

    let resolved = host.resolve(&a, "Edge1").expect("resolve Edge1");
    assert!(!host.is_degenerate(&resolved).expect("resolved degeneracy"));
    assert!(host.resolve(&a, "Nope").is_none());

    let mesh = host
        .tessellate(&a, &TessellationOptions::default())
        .expect("tessellate");
    assert_eq!(mesh.triangle_count(), 1);

    assert_saved(&host, &a);
    let loaded = host.load_shape(&[1, 2, 3]).expect("load_shape");
    assert_saved(&host, &loaded);
    assert!(
        host.load_shape(&[9, 9]).is_none(),
        "guest rejects bad bytes"
    );

    // The primitive constructors cross the same wire as `make_box`.
    let sphere = host.make_sphere(2.0, Vector3::zero()).expect("make_sphere");
    assert_saved(&host, &sphere);
    let cylinder = host
        .make_cylinder(1.0, 2.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
        .expect("make_cylinder");
    assert_saved(&host, &cylinder);
    let cone = host
        .make_cone(1.0, 0.5, 2.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
        .expect("make_cone");
    assert_saved(&host, &cone);
    let vertex = host.make_vertex(Vector3::zero()).expect("make_vertex");
    assert_saved(&host, &vertex);

    // The analytic curve doorway: a segment in, the basis `Line` out.
    let segment = ferrocad_curves::EdgeCurve::LineSegment(
        ferrocad_curves::LineSegment::new(Vector3::zero(), Vector3::new(1.0, 0.0, 0.0))
            .expect("segment"),
    );
    let edge = host.make_edge(&segment).expect("make_edge");
    assert_saved(&host, &edge);
    assert!(matches!(
        host.curve_of(&a).expect("curve_of"),
        ferrocad_curves::EdgeCurve::Line(_)
    ));
}

#[test]
fn a_trap_retires_and_stale_handles_are_refused() {
    let host = host();
    let generation = host.generation();
    assert_eq!(generation, 1);
    let shape = host.make_box(1.0, 1.0, 1.0).expect("make_box");

    // The fixture traps on this sentinel, so `load_shape` swallows a trap.
    assert!(host.load_shape(&[0xff]).is_none());
    assert_eq!(
        host.generation(),
        generation + 1,
        "a trap bumps the generation"
    );

    // The pre-trap handle is rejected before it reaches the new store.
    assert!(matches!(host.validate(&shape), Err(HostError::StaleShape)));
    assert!(host.save_shape(&shape).is_empty());

    // The next call respawns and serves, and the new handle is usable.
    let fresh = host.make_box(1.0, 1.0, 1.0).expect("respawned make_box");
    assert_eq!(assert_saved(&host, &fresh), 1);
}

#[test]
fn cheap_queries_and_fanout_map_through_the_trait() {
    let host = host();
    // The fixture reads `dx` as its face count.
    let shape = host.make_box(4.0, 1.0, 1.0).expect("make_box");

    assert!(host.is_valid(&shape));
    assert_eq!(host.element_kind(&shape), Some(ElementKind::Solid));
    assert!(host.shape_hash(&shape).is_ok());
    assert_eq!(host.count_sub_shapes(&shape, "Face").expect("faces"), 4);
    assert_eq!(host.count_sub_shapes(&shape, "Edge").expect("edges"), 1);

    let names = host.elements(&shape, ElementKind::Face);
    assert_eq!(names.len(), 4);
    assert_eq!(names[0].name, "Face1");

    let children = host
        .sub_shapes(&shape, ElementKind::Face)
        .expect("sub-shapes fanout");
    assert_eq!(children.len(), 4);
    for child in &children {
        assert!(host.validate(child).is_ok(), "owned child handle");
    }
}

#[test]
fn cancel_interrupts_an_in_flight_call_and_respawns() {
    let host = Arc::new(host());
    let generation = host.generation();
    let handle = host.make_box(1.0, 1.0, 1.0).expect("make_box");

    std::thread::scope(|scope| {
        let call = scope.spawn(|| host.make_box(999.0, 1.0, 1.0));
        let mut cancelled = false;
        for _ in 0..400 {
            if host.cancel() {
                cancelled = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(cancelled, "the worker never entered the spinning call");

        let error = call.join().expect("call thread").expect_err("cancelled");
        assert!(
            matches!(
                error.downcast_ref::<HostError>(),
                Some(HostError::Cancelled)
            ),
            "expected Cancelled, got {error:?}"
        );
    });

    assert_eq!(host.generation(), generation + 1);
    assert!(matches!(host.validate(&handle), Err(HostError::StaleShape)));

    let fresh = host.make_box(1.0, 1.0, 1.0).expect("respawned make_box");
    assert_eq!(assert_saved(&host, &fresh), 1);
}

#[test]
fn cancel_while_idle_does_not_kill_the_next_call() {
    let host = host();
    assert!(!host.cancel(), "idle cancel is a no-op");

    let shape = host.make_box(1.0, 1.0, 1.0).expect("next call succeeds");
    assert!(host.validate(&shape).is_ok());

    // Cancel again once the call has finished; the following call must be
    // unaffected (the epoch deadline is re-armed per call).
    assert!(!host.cancel());
    let again = host.make_box(1.0, 1.0, 1.0).expect("still succeeds");
    assert!(host.validate(&again).is_ok());
}

#[test]
fn a_handle_from_another_host_is_refused() {
    let first = host();
    let second = host();
    let shape = first.make_box(1.0, 1.0, 1.0).expect("make_box");

    // Same generation, different token: WrongHost, not StaleShape.
    assert!(matches!(second.validate(&shape), Err(HostError::WrongHost)));
    assert!(second.bounds(&shape).is_none());
    // The owning host still accepts it.
    assert!(first.validate(&shape).is_ok());
    assert!(first.bounds(&shape).is_some());
}

#[test]
fn a_dropped_shape_is_released_at_the_next_call() {
    let host = host();
    let a = host.make_box(1.0, 1.0, 1.0).expect("make_box");
    let b = host.make_box(1.0, 1.0, 1.0).expect("make_box");
    let c = host.make_box(1.0, 1.0, 1.0).expect("make_box");
    assert_eq!(assert_saved(&host, &a), 3, "three live guest shapes");

    // The drops only queue leases; they do not touch the store.
    drop(a);
    drop(b);
    drop(c);

    // The next call drains the queue and runs the guest destructors.
    let d = host.make_box(1.0, 1.0, 1.0).expect("make_box");
    assert_eq!(assert_saved(&host, &d), 1, "three released, one created");
}

#[test]
fn clones_keep_the_resource_alive() {
    let host = host();
    let a = host.make_box(1.0, 1.0, 1.0).expect("make_box");
    let clone = a.clone();
    drop(a);

    // One clone still owns the lease; the resource must not be released.
    assert_eq!(assert_saved(&host, &clone), 1);

    drop(clone);
    let b = host.make_box(1.0, 1.0, 1.0).expect("make_box");
    assert_eq!(assert_saved(&host, &b), 1, "the last clone released it");
}

#[test]
fn dto_ops_round_trip_through_the_trait() {
    let host = host();
    let a = host.make_box(2.0, 3.0, 4.0).expect("make_box");

    assert_eq!(host.surface_type(&a).as_deref(), Some("Part::GeomPlane"));
    match host.surface_data(&a) {
        Some(ferrocad_geom::SurfaceData::Plane { .. }) => {}
        other => panic!("expected a plane surface, got {other:?}"),
    }

    let spec = ferrocad_geom::SurfaceSpec::Plane {
        origin: Vector3::zero(),
        normal: Vector3::new(0.0, 0.0, 1.0),
        x_dir: Vector3::new(1.0, 0.0, 0.0),
        direct: true,
    };
    let band = host
        .make_face_on_band(&spec, 0.0, 10.0, 0.0, 10.0)
        .expect("make_face_on_band");
    assert_saved(&host, &band);
    let face = host
        .make_face_on_surface(&spec, &[])
        .expect("make_face_on_surface");
    assert_saved(&host, &face);

    let grid = vec![
        vec![Vector3::zero(), Vector3::new(1.0, 0.0, 0.0)],
        vec![Vector3::new(0.0, 1.0, 0.0), Vector3::new(1.0, 1.0, 0.0)],
    ];
    let surface = host
        .bspline_surface_interpolate(&grid)
        .expect("bspline_surface_interpolate");
    assert!(!surface.u_knots.is_empty());

    let edges = host.elements(&a, ElementKind::Edge);
    assert!(
        host.face_curve_on_surface(&a, &edges[0].shape)
            .expect("face_curve_on_surface")
            .is_none()
    );

    // The analytic curve doorway over the fixture: segment in, line out.
    let segment = ferrocad_curves::EdgeCurve::LineSegment(
        ferrocad_curves::LineSegment::new(Vector3::zero(), Vector3::new(1.0, 0.0, 0.0))
            .expect("segment"),
    );
    let edge = host.make_edge(&segment).expect("make_edge");
    assert!(matches!(
        host.curve_of(&edge).expect("curve_of"),
        ferrocad_curves::EdgeCurve::Line(_)
    ));

    // The fixture echoes the curve, so an edit returns it unchanged; the point
    // is that the `nurbs-curve`/`bspline-edit` records cross the wire.
    let poles = vec![
        Vector3::zero(),
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(2.0, 0.0, 0.0),
        Vector3::new(3.0, 0.0, 0.0),
    ];
    let nurbs =
        ferrocad_curves::NurbsCurve::new(3, vec![0.0, 1.0], vec![4, 4], poles, vec![1.0; 4])
            .expect("nurbs");
    let edited = host
        .bspline_edit(
            &nurbs,
            &ferrocad_geom::BsplineEdit::IncreaseDegree { degree: 4 },
        )
        .expect("bspline_edit");
    assert_eq!(edited.degree(), nurbs.degree());
}

#[test]
fn a_stale_drop_does_not_release_a_new_instances_resource() {
    let host = host();
    let stale = host.make_box(1.0, 1.0, 1.0).expect("make_box");

    // Retire generation 1, then create a resource in generation 2. The new
    // instance reuses id 1, which is exactly the collision the guard covers.
    assert!(host.load_shape(&[0xff]).is_none());
    let fresh = host.make_box(1.0, 1.0, 1.0).expect("respawned make_box");

    // Queue the pre-retire lease, then drain it with a call that creates nothing.
    drop(stale);
    let _ = host.capabilities();

    // Without the generation guard the drain would have released `fresh` (id 1).
    assert_eq!(assert_saved(&host, &fresh), 1);
}
