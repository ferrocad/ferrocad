//! The shared [`GeometryBackend`] conformance suite.
//!
//! There is **one** geometry implementation — `ferrocad_occt::OcctBackend` —
//! linked both into the native binary and into the wasm guest. Native and wasm
//! therefore differ only in the *doorway* (direct calls vs the `alloc`/`invoke`
//! transport). This suite is the contract that doorway must satisfy: the same
//! checks run against the native backend and against the wasm host, so a
//! transport gap shows up as an explicit "unsupported" entry instead of drifting
//! silently.
//!
//! Two assertions use the report:
//!
//! - [`Report::assert_full`] — the native reference must support every check.
//! - [`Report::assert_baseline`] — the wasm host must still support the ops it
//!   claims (a checked-in floor), and may support more. Growing the baseline is
//!   how the demand backlog shrinks; it must never shrink to hide a regression.
//!
//! A check reports [`Outcome::Unsupported`] when the backend leaves the trait's
//! default implementation in place (the default returns
//! [`UnsupportedOperation`], `None` or an empty collection). Any other failure
//! is a real conformance failure.

use ferrocad_curves::{EdgeCurve, LineSegment, NurbsCurve};
use ferrocad_geom::{
    BsplineEdit, Continuity, ElementKind, ElementRef, GeomError, GeometryBackend, Shape,
    SurfaceData, SurfaceSpec, TessellationOptions, ToleranceKind, UnsupportedOperation,
};
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};

pub mod bench;

/// The display deflection every check tessellates with.
const DEFLECTION: f64 = 0.2;

/// One check's verdict.
enum Outcome {
    Pass,
    Unsupported,
    Fail(String),
}

type Check = fn(&dyn GeometryBackend, &Fixture) -> Outcome;

/// The shapes the checks share: a 10 mm box, an equal second box, a 5 mm box at
/// the origin, and the first face/edge/vertex of the 10 mm box.
struct Fixture {
    a: Shape,
    b: Shape,
    c: Shape,
    face: Option<Shape>,
    edge: Option<Shape>,
    vertex: Option<Shape>,
    edge_name: Option<String>,
}

/// A conformance failure: the backend answered, but wrongly.
#[derive(Debug)]
pub struct Failure {
    pub check: &'static str,
    pub detail: String,
}

/// The measured result of one run.
#[derive(Debug, Default)]
pub struct Report {
    /// Checks the backend passed.
    pub supported: Vec<&'static str>,
    /// Checks left on the trait's default implementation (the demand backlog).
    pub unsupported: Vec<&'static str>,
    /// Checks that returned a wrong answer.
    pub failed: Vec<Failure>,
}

impl Report {
    /// Assert the backend supports **every** check (the native reference).
    pub fn assert_full(&self, label: &str) {
        assert!(
            self.failed.is_empty(),
            "{label}: {} conformance failure(s)\n{}",
            self.failed.len(),
            self.render()
        );
        assert!(
            self.unsupported.is_empty(),
            "{label}: {} check(s) left on the default implementation\n{}",
            self.unsupported.len(),
            self.render()
        );
    }

    /// Assert no check failed and every `baseline` op is still supported.
    ///
    /// The baseline is a floor: the backend may support ops beyond it. Remove a
    /// name only when that op is deliberately dropped from the wire, never to
    /// paper over a regression.
    pub fn assert_baseline(&self, label: &str, baseline: &[&'static str]) {
        assert!(
            self.failed.is_empty(),
            "{label}: {} conformance failure(s)\n{}",
            self.failed.len(),
            self.render()
        );
        let missing: Vec<&str> = baseline
            .iter()
            .filter(|name| !self.supported.contains(name))
            .copied()
            .collect();
        assert!(
            missing.is_empty(),
            "{label}: regressed on {missing:?}\n{}",
            self.render()
        );
    }

    /// A human-readable summary for CI logs.
    pub fn render(&self) -> String {
        let mut out = format!(
            "conformance: {} supported, {} unsupported, {} failed\n",
            self.supported.len(),
            self.unsupported.len(),
            self.failed.len()
        );
        if !self.unsupported.is_empty() {
            out.push_str(&format!(
                "  unsupported (demand backlog): {}\n",
                self.unsupported.join(", ")
            ));
        }
        for failure in &self.failed {
            out.push_str(&format!("  FAILED {}: {}\n", failure.check, failure.detail));
        }
        out
    }
}

/// Run the full suite against `backend`.
pub fn run(backend: &dyn GeometryBackend) -> Report {
    let mut report = Report::default();
    let fixture = match build_fixture(backend) {
        Ok(fixture) => fixture,
        Err(detail) => {
            report.failed.push(Failure {
                check: "make_box",
                detail,
            });
            return report;
        }
    };
    // `make_box` built the fixture, so it is supported by construction.
    report.supported.push("make_box");

    for (name, check) in CHECKS {
        match check(backend, &fixture) {
            Outcome::Pass => report.supported.push(name),
            Outcome::Unsupported => report.unsupported.push(name),
            Outcome::Fail(detail) => report.failed.push(Failure {
                check: name,
                detail,
            }),
        }
    }
    report
}

fn build_fixture(backend: &dyn GeometryBackend) -> Result<Fixture, String> {
    let make =
        |l: f64, w: f64, h: f64| backend.make_box(l, w, h).map_err(|error| error.to_string());
    let a = make(10.0, 10.0, 10.0).map_err(|error| format!("make_box(10): {error}"))?;
    let b = make(10.0, 10.0, 10.0).map_err(|error| format!("make_box(10): {error}"))?;
    let c = make(5.0, 5.0, 5.0).map_err(|error| format!("make_box(5): {error}"))?;

    let edges = backend.elements(&a, ElementKind::Edge);
    let faces = backend.elements(&a, ElementKind::Face);
    let vertices = backend.elements(&a, ElementKind::Vertex);
    let (edge, edge_name) = match edges.first() {
        Some(first) => (Some(first.shape.clone()), Some(first.name.clone())),
        None => (None, None),
    };
    Ok(Fixture {
        a,
        b,
        c,
        face: faces.first().map(|element| element.shape.clone()),
        edge,
        vertex: vertices.first().map(|element| element.shape.clone()),
        edge_name,
    })
}

fn opts() -> TessellationOptions {
    TessellationOptions::absolute(DEFLECTION)
}

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= 1e-6 * (1.0 + expected.abs())
}

fn close3(actual: Vector3, x: f64, y: f64, z: f64) -> bool {
    close(actual.x, x) && close(actual.y, y) && close(actual.z, z)
}

/// Map a `GeomError` to an [`Outcome`]: the trait's default `unsupported(..)` is
/// a doorway gap, anything else is a real failure.
fn classify<T>(result: Result<T, GeomError>) -> Result<T, Outcome> {
    match result {
        Ok(value) => Ok(value),
        Err(error) if error.downcast_ref::<UnsupportedOperation>().is_some() => {
            Err(Outcome::Unsupported)
        }
        Err(error) => Err(Outcome::Fail(error.to_string())),
    }
}

macro_rules! attempt {
    ($expression:expr) => {
        match classify($expression) {
            Ok(value) => value,
            Err(outcome) => return outcome,
        }
    };
}

fn triangles(backend: &dyn GeometryBackend, shape: &Shape) -> Result<usize, Outcome> {
    let mesh = classify(backend.tessellate(shape, &opts()))?;
    Ok(mesh.triangles.len() / 3)
}

/// Every check, in report order.
const CHECKS: &[(&str, Check)] = &[
    ("elements", elements),
    ("tessellate", tessellate),
    ("fuse", fuse),
    ("cut", cut),
    ("fillet", fillet),
    ("resolve", resolve),
    ("place", place),
    ("relocate", relocate),
    ("transform", transform),
    ("save_shape", save_shape),
    ("load_shape", load_shape),
    ("step_bytes", step_bytes),
    ("from_step_bytes", from_step_bytes),
    ("iges_bytes", iges_bytes),
    ("bounds", bounds),
    ("optimal_bounds", optimal_bounds),
    ("mass_properties", mass_properties),
    ("center_of_mass", center_of_mass),
    ("static_moments", static_moments),
    ("inertia_matrix", inertia_matrix),
    ("principal_properties", principal_properties),
    ("shape_type", shape_type),
    ("element_kind", element_kind),
    ("surface_type", surface_type),
    ("surface_data", surface_data),
    ("planar_normal", planar_normal),
    ("edge_value_at", edge_value_at),
    ("edge_derivative_at", edge_derivative_at),
    ("edge_curvature_at", edge_curvature_at),
    ("edge_parameter_by_length", edge_parameter_by_length),
    ("edge_discretize", edge_discretize),
    ("edge_first_vertex", edge_first_vertex),
    ("edge_last_vertex", edge_last_vertex),
    ("face_value_at", face_value_at),
    ("face_normal_at", face_normal_at),
    ("face_curvature_at", face_curvature_at),
    ("face_derivative_at", face_derivative_at),
    ("face_uv_nodes", face_uv_nodes),
    ("surface_normal", surface_normal),
    ("surface_parameter", surface_parameter),
    ("surface_bounds", surface_bounds),
    ("surface_curvature", surface_curvature),
    ("surface_periodicity", surface_periodicity),
    ("face_is_part_of_domain", face_is_part_of_domain),
    ("outer_wire", outer_wire),
    ("vertex_point", vertex_point),
    ("clean", clean),
    ("refine", refine),
    ("children", children),
    ("count_sub_shapes", count_sub_shapes),
    ("curve_of", curve_of),
    ("line_direction", line_direction),
    ("is_equal", is_equal),
    ("is_valid", is_valid),
    ("same_shape", same_shape),
    ("is_degenerate", is_degenerate),
    ("is_closed", is_closed),
    ("is_seam", is_seam),
    ("is_infinite", is_infinite),
    ("shape_tolerance", shape_tolerance),
    ("edge_parameter_range", edge_parameter_range),
    ("face_parameter_range", face_parameter_range),
    ("shape_hash", shape_hash),
    ("brep_string", brep_string),
    ("orientation", orientation),
    ("reversed", reversed),
    ("common", common),
    ("make_compound", make_compound),
    ("make_edge", make_edge),
    ("make_wire", make_wire),
    ("make_face", make_face),
    ("make_shell", make_shell),
    ("make_solid", make_solid),
    ("sew", sew),
    ("connect_edges_to_wires", connect_edges_to_wires),
    ("make_wires", make_wires),
    ("transform_geometry", transform_geometry),
    ("general_transform", general_transform),
    ("fix_shape", fix_shape),
    ("section", section),
    ("complement", complement),
    ("remove_internal_wires", remove_internal_wires),
    ("split_edge", split_edge),
    ("with_orientation", with_orientation),
    ("slice", slice),
    ("make_loft", make_loft),
    ("make_ruled_surface", make_ruled_surface),
    ("make_pipe", make_pipe),
    ("make_filled_face", make_filled_face),
    ("dump_string", dump_string),
    ("from_brep_string", from_brep_string),
    ("brep_binary", brep_binary),
    ("from_brep_binary", from_brep_binary),
    ("stl_bytes", stl_bytes),
    ("dist_to_shape", dist_to_shape),
    ("global_tolerance", global_tolerance),
    ("tolerance_in", tolerance_in),
    ("tolerance_over", tolerance_over),
    ("shell_free_edges", shell_free_edges),
    ("is_inside", is_inside),
    ("is_partner", is_partner),
    ("make_bspline_edge", make_bspline_edge),
    ("make_bspline_poles", make_bspline_poles),
    ("to_nurbs", to_nurbs),
    ("bspline_surface_interpolate", bspline_surface_interpolate),
    ("bspline_surface_face", bspline_surface_face),
    ("face_curve_on_surface", face_curve_on_surface),
    ("face_validate", face_validate),
    ("bspline_edit", bspline_edit),
    ("revolve", revolve),
    ("chamfer", chamfer),
    ("child_shapes_of_type", child_shapes_of_type),
    ("general_fuse", general_fuse),
    ("make_shape_from_mesh", make_shape_from_mesh),
    ("ancestors", ancestors),
    ("continuity", continuity),
    ("reflect_lines", reflect_lines),
    ("make_helix", make_helix),
    ("make_thread", make_thread),
    ("fillet_variable", fillet_variable),
    ("make_face_on_surface", make_face_on_surface),
    ("make_face_on_band", make_face_on_band),
    ("make_sphere", make_sphere),
    ("make_cylinder", make_cylinder),
    ("make_cone", make_cone),
    ("make_vertex", make_vertex),
    ("copy_shape", copy_shape),
    ("extrude", extrude),
    ("make_offset", make_offset),
    ("make_thickness", make_thickness),
    ("make_faces", make_faces),
    ("make_comp_solid", make_comp_solid),
    ("make_shell_from_wires", make_shell_from_wires),
    // `make_evolved` is wired through WIT but has no check: native OCCT 8.0.1
    // returns a done-but-null shape that `ferrocad_occt::make_evolved`
    // dereferences, so the process aborts for every input (an existing kernel
    // bug, not a doorway one). Add the check once the native op is guarded.
    ("add_wire_to_face", add_wire_to_face),
    ("defeature", defeature),
    ("project", project),
    ("project_shape", project_shape),
    // `from_iges_bytes` is wired through WIT but has no shared check: the native
    // op stages the bytes in a temp file and is compiled out of the wasm kernel
    // (`#[cfg(not(target_arch = "wasm32"))]`), so the WIT doorway reports it as
    // unsupported. Native IGES import is covered by the reader's own tests.
    ("null_shape", null_shape),
    ("limit_tolerance", limit_tolerance),
    ("fix_tolerance", fix_tolerance),
    ("edge_center_of_curvature_at", edge_center_of_curvature_at),
];

fn elements(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let edges = backend.elements(&fixture.a, ElementKind::Edge);
    if edges.is_empty() {
        return Outcome::Unsupported;
    }
    if edges.len() != 12 {
        return Outcome::Fail(format!("expected 12 edges, got {}", edges.len()));
    }
    let faces = backend.elements(&fixture.a, ElementKind::Face);
    if faces.len() != 6 {
        return Outcome::Fail(format!("expected 6 faces, got {}", faces.len()));
    }
    let vertices = backend.elements(&fixture.a, ElementKind::Vertex);
    if vertices.len() != 8 {
        return Outcome::Fail(format!("expected 8 vertices, got {}", vertices.len()));
    }
    Outcome::Pass
}

fn tessellate(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match triangles(backend, &fixture.a) {
        Ok(12) => Outcome::Pass,
        Ok(count) => Outcome::Fail(format!("expected 12 triangles, got {count}")),
        Err(outcome) => outcome,
    }
}

fn fuse(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let result = attempt!(backend.fuse(&fixture.a, &fixture.b, 0.0));
    match triangles(backend, &result.shape) {
        Ok(12) => Outcome::Pass,
        Ok(count) => Outcome::Fail(format!("expected 12 triangles, got {count}")),
        Err(outcome) => outcome,
    }
}

fn cut(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let result = attempt!(backend.cut(&fixture.a, &fixture.c, 0.0));
    match triangles(backend, &result.shape) {
        Ok(0) | Err(Outcome::Unsupported) => Outcome::Fail("cut produced no mesh".to_string()),
        Ok(_) => Outcome::Pass,
        Err(outcome) => outcome,
    }
}

fn fillet(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let (Some(edge), Some(name)) = (&fixture.edge, &fixture.edge_name) else {
        return Outcome::Unsupported;
    };
    let edges = [ElementRef {
        shape: edge.clone(),
        name: name.clone(),
    }];
    let result = attempt!(backend.fillet(&fixture.a, &edges, 1.0));
    match triangles(backend, &result.shape) {
        Ok(40) => Outcome::Pass,
        Ok(count) => Outcome::Fail(format!("expected 40 triangles, got {count}")),
        Err(outcome) => outcome,
    }
}

fn resolve(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(name) = &fixture.edge_name else {
        return Outcome::Unsupported;
    };
    match backend.resolve(&fixture.a, name) {
        Some(_) => Outcome::Pass,
        None => Outcome::Unsupported,
    }
}

fn place(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    moved(backend, fixture, true)
}

fn relocate(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    moved(backend, fixture, false)
}

fn moved(backend: &dyn GeometryBackend, fixture: &Fixture, place: bool) -> Outcome {
    let placement = Placement::new(Vector3::new(5.0, 0.0, 0.0), Rotation::identity());
    let shape = if place {
        attempt!(backend.place(&fixture.a, &placement))
    } else {
        attempt!(backend.relocate(&fixture.a, &placement))
    };
    match triangles(backend, &shape) {
        Ok(12) => Outcome::Pass,
        Ok(count) => Outcome::Fail(format!("expected 12 triangles, got {count}")),
        Err(outcome) => outcome,
    }
}

/// A 100 mm world-space translation, applied as a matrix rather than a
/// [`Placement`] (the `Feature.transformGeometry` / `Shape.transformShape` path).
fn transform(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let matrix = Matrix4::translation(100.0, 0.0, 0.0);
    let shape = attempt!(backend.transform(&fixture.a, &matrix));
    match backend.bounds(&shape) {
        Some((min, max)) if close3(min, 100.0, 0.0, 0.0) && close3(max, 110.0, 10.0, 10.0) => {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!(
            "transformed bounds ({}, {}, {})..({}, {}, {})",
            min.x, min.y, min.z, max.x, max.y, max.z
        )),
        None => Outcome::Fail("the transformed shape has no bounds".to_string()),
    }
}

fn planar_normal(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    match backend.planar_normal(face) {
        None => Outcome::Unsupported,
        Some(normal) if (normal.length() - 1.0).abs() <= 1e-6 => Outcome::Pass,
        Some(normal) => Outcome::Fail(format!(
            "the plane normal is not a unit vector: ({}, {}, {})",
            normal.x, normal.y, normal.z
        )),
    }
}

fn line_direction(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    match backend.line_direction(edge) {
        None => Outcome::Unsupported,
        // OCCT reports the tangent with the parameter's magnitude (a 10 mm edge
        // answers `(0, 0, 10)`), so the contract is "parallel to the edge", not
        // "unit vector".
        Some(direction) if direction.length() > 0.0 && direction.length().is_finite() => {
            Outcome::Pass
        }
        Some(direction) => Outcome::Fail(format!(
            "the line direction is degenerate: ({}, {}, {})",
            direction.x, direction.y, direction.z
        )),
    }
}

fn edge_parameter_range(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let (first, last) = attempt!(backend.edge_parameter_range(edge));
    if first.is_finite() && last.is_finite() && last > first {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("edge parameter range {first}..{last}"))
    }
}

fn face_parameter_range(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u0, u1, v0, v1) = attempt!(backend.face_parameter_range(face));
    let finite = [u0, u1, v0, v1].iter().all(|value| value.is_finite());
    if finite && u1 > u0 && v1 > v0 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("face parameter bounds u {u0}..{u1}, v {v0}..{v1}"))
    }
}

fn is_seam(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let (Some(edge), Some(face)) = (&fixture.edge, &fixture.face) else {
        return Outcome::Fail("the fixture has no edge/face".to_string());
    };
    match attempt!(backend.is_seam(edge, face)) {
        false => Outcome::Pass,
        true => Outcome::Fail("a box edge is reported as a seam of a box face".to_string()),
    }
}

fn is_infinite(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if backend.is_infinite(&fixture.a) {
        Outcome::Fail("a 10 mm box is reported as infinite".to_string())
    } else {
        Outcome::Pass
    }
}

fn mid_uv(backend: &dyn GeometryBackend, face: &Shape) -> Result<(f64, f64), Outcome> {
    let (u0, u1, v0, v1) = classify(backend.surface_bounds(face))?;
    Ok(((u0 + u1) / 2.0, (v0 + v1) / 2.0))
}

fn edge_value_at(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let (first, last) = attempt!(backend.edge_parameter_range(edge));
    let point = attempt!(backend.edge_value_at(edge, (first + last) / 2.0));
    if point.x.is_finite() && point.y.is_finite() && point.z.is_finite() {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("edge value at the midpoint: {point:?}"))
    }
}

fn edge_derivative_at(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let (first, last) = attempt!(backend.edge_parameter_range(edge));
    let derivative = attempt!(backend.edge_derivative_at(edge, (first + last) / 2.0, 1));
    if derivative.length() > 0.0 && derivative.length().is_finite() {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("degenerate edge derivative {derivative:?}"))
    }
}

fn edge_curvature_at(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let (first, last) = attempt!(backend.edge_parameter_range(edge));
    let curvature = attempt!(backend.edge_curvature_at(edge, (first + last) / 2.0));
    // Every box edge is a straight line.
    if curvature.abs() <= 1e-6 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("a straight edge reports curvature {curvature}"))
    }
}

fn edge_parameter_by_length(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let (first, last) = attempt!(backend.edge_parameter_range(edge));
    let half = attempt!(backend.edge_parameter_by_length(edge, (last - first) / 2.0, 1e-7));
    if half.is_finite() && half > first && half < last {
        Outcome::Pass
    } else {
        Outcome::Fail(format!(
            "parameter at half length: {half} (range {first}..{last})"
        ))
    }
}

fn edge_discretize(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    // Mode 0 = a fixed number of points; `NaN` bounds mean the whole edge.
    let points = attempt!(backend.edge_discretize(edge, 0, 5.0, 0.0, 2, f64::NAN, f64::NAN));
    if points.len() >= 2 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("discretized into {} point(s)", points.len()))
    }
}

fn edge_vertices(backend: &dyn GeometryBackend, fixture: &Fixture, first: bool) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let vertex = if first {
        attempt!(backend.edge_first_vertex(edge))
    } else {
        attempt!(backend.edge_last_vertex(edge))
    };
    match backend.vertex_point(&vertex) {
        Some(_) => Outcome::Pass,
        None => Outcome::Fail("the edge's vertex has no point".to_string()),
    }
}

fn edge_first_vertex(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    edge_vertices(backend, fixture, true)
}

fn edge_last_vertex(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    edge_vertices(backend, fixture, false)
}

fn face_value_at(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    let point = attempt!(backend.face_value_at(face, u, v));
    if point.x.is_finite() && point.y.is_finite() && point.z.is_finite() {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("face value at mid-UV: {point:?}"))
    }
}

fn face_normal_at(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    match backend.face_normal_at(face, u, v) {
        Err(error) if error.downcast_ref::<UnsupportedOperation>().is_some() => {
            Outcome::Unsupported
        }
        Err(error) => Outcome::Fail(error.to_string()),
        Ok(normal) if normal.length() > 0.0 && normal.length().is_finite() => Outcome::Pass,
        Ok(normal) => Outcome::Fail(format!("degenerate face normal {normal:?}")),
    }
}

fn face_curvature_at(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    let (first, second) = attempt!(backend.face_curvature_at(face, u, v));
    // A box face is planar.
    if first.abs() <= 1e-6 && second.abs() <= 1e-6 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!(
            "a planar face reports curvatures {first}, {second}"
        ))
    }
}

fn face_derivative_at(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    let (du, dv) = attempt!(backend.face_derivative_at(face, u, v, 1));
    if du.length().is_finite() && dv.length().is_finite() && du.length() > 0.0 && dv.length() > 0.0
    {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("face derivatives du {du:?}, dv {dv:?}"))
    }
}

fn face_uv_nodes(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let nodes = attempt!(backend.face_uv_nodes(face));
    if nodes.is_empty() {
        Outcome::Fail("the face has no UV nodes (is it triangulated?)".to_string())
    } else {
        Outcome::Pass
    }
}

fn surface_normal(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    let normal = attempt!(backend.surface_normal(face, u, v));
    if normal.length() > 0.0 && normal.length().is_finite() {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("degenerate surface normal {normal:?}"))
    }
}

fn surface_parameter(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    let point = attempt!(backend.face_value_at(face, u, v));
    let (found_u, found_v) = attempt!(backend.surface_parameter(face, point));
    if close(found_u, u) && close(found_v, v) {
        Outcome::Pass
    } else {
        Outcome::Fail(format!(
            "surface parameter round-trip: ({u}, {v}) -> ({found_u}, {found_v})"
        ))
    }
}

fn surface_bounds(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u0, u1, v0, v1) = attempt!(backend.surface_bounds(face));
    if [u0, u1, v0, v1].iter().all(|value| value.is_finite()) && u1 > u0 && v1 > v0 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("surface bounds u {u0}..{u1}, v {v0}..{v1}"))
    }
}

fn surface_curvature(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    let (first, second) = attempt!(backend.surface_curvature(face, u, v));
    if first.abs() <= 1e-6 && second.abs() <= 1e-6 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!(
            "a planar surface reports curvatures {first}, {second}"
        ))
    }
}

fn surface_periodicity(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u_periodic, v_periodic, _, _) = attempt!(backend.surface_periodicity(face));
    if u_periodic || v_periodic {
        Outcome::Fail("a plane is reported as periodic".to_string())
    } else {
        Outcome::Pass
    }
}

fn face_is_part_of_domain(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let (u, v) = match mid_uv(backend, face) {
        Ok(uv) => uv,
        Err(outcome) => return outcome,
    };
    match attempt!(backend.face_is_part_of_domain(face, u, v)) {
        true => Outcome::Pass,
        false => Outcome::Fail("the mid-UV point is outside the face domain".to_string()),
    }
}

/// The fixture box's six faces.
fn box_faces(backend: &dyn GeometryBackend, fixture: &Fixture) -> Result<Vec<Shape>, Outcome> {
    let faces: Vec<Shape> = backend
        .elements(&fixture.a, ElementKind::Face)
        .into_iter()
        .map(|element| element.shape)
        .collect();
    if faces.is_empty() {
        Err(Outcome::Fail("the box has no faces".to_string()))
    } else {
        Ok(faces)
    }
}

fn make_edge(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    // A box edge's `curve_of` is the *infinite* line through it, which
    // `make_edge` refuses by design; build a bounded segment instead.
    let Ok(segment) = LineSegment::new(Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0))
    else {
        return Outcome::Fail("could not build the line segment".to_string());
    };
    let made = attempt!(backend.make_edge(&EdgeCurve::LineSegment(segment)));
    match backend.element_kind(&made) {
        Some(ElementKind::Edge) => Outcome::Pass,
        other => Outcome::Fail(format!("make_edge produced {other:?}")),
    }
}

fn make_wire(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let wire = attempt!(backend.make_wire(std::slice::from_ref(edge)));
    match backend.element_kind(&wire) {
        Some(ElementKind::Wire) => Outcome::Pass,
        other => Outcome::Fail(format!("make_wire produced {other:?}")),
    }
}

fn make_face(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let made = attempt!(backend.make_face(&[wire]));
    match backend.element_kind(&made) {
        Some(ElementKind::Face) => Outcome::Pass,
        other => Outcome::Fail(format!("make_face produced {other:?}")),
    }
}

fn make_shell(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let faces = match box_faces(backend, fixture) {
        Ok(faces) => faces,
        Err(outcome) => return outcome,
    };
    let shell = attempt!(backend.make_shell(&faces));
    let face_count = attempt!(backend.count_sub_shapes(&shell, "Face"));
    match backend.element_kind(&shell) {
        Some(ElementKind::Shell) if face_count == faces.len() => Outcome::Pass,
        Some(ElementKind::Shell) => Outcome::Fail(format!(
            "the shell has {face_count} faces, expected {}",
            faces.len()
        )),
        other => Outcome::Fail(format!("make_shell produced {other:?}")),
    }
}

fn make_solid(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let faces = match box_faces(backend, fixture) {
        Ok(faces) => faces,
        Err(outcome) => return outcome,
    };
    let shell = attempt!(backend.make_shell(&faces));
    let solid = attempt!(backend.make_solid(&shell));
    if backend.element_kind(&solid) != Some(ElementKind::Solid) {
        return Outcome::Fail(format!(
            "make_solid produced {:?}",
            backend.element_kind(&solid)
        ));
    }
    let volume = backend
        .mass_properties(&solid)
        .map(|mass| mass.volume)
        .unwrap_or(0.0);
    if (volume - 1000.0).abs() <= 1.0 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the rebuilt solid has volume {volume}"))
    }
}

fn sew(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let sewn = attempt!(backend.sew(&fixture.a, 1e-6));
    if backend.is_valid(&sewn) {
        Outcome::Pass
    } else {
        Outcome::Fail("sewing the box produced an invalid shape".to_string())
    }
}

fn connect_edges_to_wires(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let wires = attempt!(backend.connect_edges_to_wires(&fixture.a, false, 1e-6));
    if backend.is_valid(&wires) {
        Outcome::Pass
    } else {
        Outcome::Fail("the connected wires are invalid".to_string())
    }
}

fn make_wires(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let wires = attempt!(backend.make_wires(&fixture.a, "Face", 1e-6));
    if backend.is_valid(&wires) {
        Outcome::Pass
    } else {
        Outcome::Fail("the made wires are invalid".to_string())
    }
}

/// The bounds a 100 mm +X translation of the fixture box must report.
fn translated_bounds(backend: &dyn GeometryBackend, moved: &Shape) -> Outcome {
    match backend.bounds(moved) {
        Some((min, max)) if close3(min, 100.0, 0.0, 0.0) && close3(max, 110.0, 10.0, 10.0) => {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!(
            "translated bounds ({}, {}, {})..({}, {}, {})",
            min.x, min.y, min.z, max.x, max.y, max.z
        )),
        None => Outcome::Fail("the transformed shape has no bounds".to_string()),
    }
}

fn transform_geometry(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let matrix = Matrix4::translation(100.0, 0.0, 0.0);
    let moved = attempt!(backend.transform_geometry(&fixture.a, &matrix, true));
    translated_bounds(backend, &moved)
}

fn general_transform(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let matrix = Matrix4::translation(100.0, 0.0, 0.0);
    let moved = attempt!(backend.general_transform(&fixture.a, &matrix));
    translated_bounds(backend, &moved)
}

fn fix_shape(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let fixed = attempt!(backend.fix_shape(&fixture.a, 1e-7, 1e-7, 1e-3));
    if backend.is_valid(&fixed) {
        Outcome::Pass
    } else {
        Outcome::Fail("the fixed box is invalid".to_string())
    }
}

fn section(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let matrix = Matrix4::translation(5.0, 0.0, 0.0);
    let other = attempt!(backend.transform(&fixture.a, &matrix));
    let cut = attempt!(backend.section(&fixture.a, &other));
    // `BRepAlgoAPI_Section` reports where the two *boundaries* meet: the
    // rectangle at x = 5 (the first box's +X face) and the one at x = 10 (the
    // translated box's -X face), so the compound spans 5..10 in X.
    match backend.bounds(&cut) {
        Some((min, max)) if close3(min, 5.0, 0.0, 0.0) && close3(max, 10.0, 10.0, 10.0) => {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!(
            "section bounds ({}, {}, {})..({}, {}, {})",
            min.x, min.y, min.z, max.x, max.y, max.z
        )),
        None => Outcome::Fail("the section has no bounds".to_string()),
    }
}

fn complement(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let flipped = attempt!(backend.complement(face));
    let before = backend.orientation(face);
    let after = backend.orientation(&flipped);
    if before.is_some() && after.is_some() && before != after {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("complement kept the orientation {after:?}"))
    }
}

fn remove_internal_wires(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let (cleaned, _performed) = attempt!(backend.remove_internal_wires(&fixture.a, 0.0));
    if backend.is_valid(&cleaned) {
        Outcome::Pass
    } else {
        Outcome::Fail("removing internal wires produced an invalid shape".to_string())
    }
}

fn split_edge(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Fail("the fixture has no edge".to_string());
    };
    let (first, last) = attempt!(backend.edge_parameter_range(edge));
    let pieces = attempt!(backend.split_edge(edge, &[(first + last) / 2.0]));
    let count = attempt!(backend.count_sub_shapes(&pieces, "Edge"));
    if count >= 2 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("split into {count} edge(s)"))
    }
}

fn with_orientation(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let flipped = attempt!(backend.with_orientation(face, "Reversed"));
    match backend.orientation(&flipped) {
        Some("Reversed") => Outcome::Pass,
        other => Outcome::Fail(format!("with_orientation produced {other:?}")),
    }
}

fn slice(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let pieces = attempt!(backend.slice(&fixture.a, Vector3::new(1.0, 0.0, 0.0), 5.0));
    if pieces.is_empty() {
        Outcome::Fail("the slice produced no pieces".to_string())
    } else {
        Outcome::Pass
    }
}

fn edge_between(
    backend: &dyn GeometryBackend,
    from: Vector3,
    to: Vector3,
) -> Result<Shape, Outcome> {
    let segment = LineSegment::new(from, to)
        .map_err(|_| Outcome::Fail("could not build the line segment".to_string()))?;
    classify(backend.make_edge(&EdgeCurve::LineSegment(segment)))
}

/// A closed 10×10 square wire at height `z`.
fn rectangle_wire(backend: &dyn GeometryBackend, z: f64) -> Result<Shape, Outcome> {
    let corners = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
    let mut edges = Vec::new();
    for index in 0..4 {
        let (ax, ay) = corners[index];
        let (bx, by) = corners[(index + 1) % 4];
        edges.push(edge_between(
            backend,
            Vector3::new(ax, ay, z),
            Vector3::new(bx, by, z),
        )?);
    }
    classify(backend.make_wire(&edges))
}

fn make_loft(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let bottom = match rectangle_wire(backend, 0.0) {
        Ok(wire) => wire,
        Err(outcome) => return outcome,
    };
    let top = match rectangle_wire(backend, 10.0) {
        Ok(wire) => wire,
        Err(outcome) => return outcome,
    };
    let loft = attempt!(backend.make_loft(&[bottom, top], false));
    match backend.bounds(&loft) {
        Some((min, max)) if close3(min, 0.0, 0.0, 0.0) && close3(max, 10.0, 10.0, 10.0) => {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!(
            "loft bounds ({}, {}, {})..({}, {}, {})",
            min.x, min.y, min.z, max.x, max.y, max.z
        )),
        None => Outcome::Fail("the loft has no bounds".to_string()),
    }
}

fn make_ruled_surface(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let first = match edge_between(
        backend,
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(10.0, 0.0, 0.0),
    ) {
        Ok(edge) => edge,
        Err(outcome) => return outcome,
    };
    let second = match edge_between(
        backend,
        Vector3::new(0.0, 10.0, 0.0),
        Vector3::new(10.0, 10.0, 0.0),
    ) {
        Ok(edge) => edge,
        Err(outcome) => return outcome,
    };
    let ruled = attempt!(backend.make_ruled_surface(&first, &second));
    match backend.element_kind(&ruled) {
        Some(ElementKind::Face) => Outcome::Pass,
        other => Outcome::Fail(format!("make_ruled_surface produced {other:?}")),
    }
}

fn make_pipe(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let spine = match edge_between(
        backend,
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 0.0, 10.0),
    ) {
        Ok(edge) => edge,
        Err(outcome) => return outcome,
    };
    let profile = match rectangle_wire(backend, 0.0) {
        Ok(wire) => wire,
        Err(outcome) => return outcome,
    };
    let pipe = attempt!(backend.make_pipe(&spine, &profile, 1e-6));
    if !backend.is_valid(&pipe) {
        return Outcome::Fail("the piped shell is invalid".to_string());
    }
    match backend.bounds(&pipe) {
        Some((min, max)) if close3(min, 0.0, 0.0, 0.0) && close3(max, 10.0, 10.0, 10.0) => {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!(
            "pipe bounds ({}, {}, {})..({}, {}, {})",
            min.x, min.y, min.z, max.x, max.y, max.z
        )),
        None => Outcome::Fail("the pipe has no bounds".to_string()),
    }
}

fn make_filled_face(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let edges: Vec<Shape> = backend
        .elements(&wire, ElementKind::Edge)
        .into_iter()
        .map(|element| element.shape)
        .collect();
    if edges.is_empty() {
        return Outcome::Fail("the outer wire has no edges".to_string());
    }
    let filled = attempt!(backend.make_filled_face(&edges));
    match backend.element_kind(&filled) {
        Some(ElementKind::Face) => Outcome::Pass,
        other => Outcome::Fail(format!("make_filled_face produced {other:?}")),
    }
}

fn volume_of(backend: &dyn GeometryBackend, shape: &Shape) -> f64 {
    backend
        .mass_properties(shape)
        .map(|mass| mass.volume)
        .unwrap_or(f64::NAN)
}

fn dump_string(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.dump_string(&fixture.a) {
        Ok(text) if !text.is_empty() => Outcome::Pass,
        Ok(_) => Outcome::Fail("the dump is empty".to_string()),
        Err(error) if error.downcast_ref::<UnsupportedOperation>().is_some() => {
            Outcome::Unsupported
        }
        Err(error) => Outcome::Fail(error.to_string()),
    }
}

fn from_brep_string(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let text = attempt!(backend.brep_string(&fixture.a));
    let shape = attempt!(backend.from_brep_string(&text));
    let volume = volume_of(backend, &shape);
    if (volume - 1000.0).abs() <= 1.0 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the BRep text rebuilt a volume of {volume}"))
    }
}

fn brep_binary(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.brep_binary(&fixture.a) {
        Ok(bytes) if !bytes.is_empty() => Outcome::Pass,
        Ok(_) => Outcome::Fail("the binary BRep is empty".to_string()),
        Err(error) if error.downcast_ref::<UnsupportedOperation>().is_some() => {
            Outcome::Unsupported
        }
        Err(error) => Outcome::Fail(error.to_string()),
    }
}

fn from_brep_binary(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let bytes = attempt!(backend.brep_binary(&fixture.a));
    let shape = attempt!(backend.from_brep_binary(&bytes));
    let volume = volume_of(backend, &shape);
    if (volume - 1000.0).abs() <= 1.0 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the binary BRep rebuilt a volume of {volume}"))
    }
}

fn stl_bytes(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.stl_bytes(&fixture.a, DEFLECTION) {
        Ok(bytes) if bytes.len() > 84 => Outcome::Pass,
        Ok(bytes) => Outcome::Fail(format!("the STL is {} byte(s)", bytes.len())),
        Err(error) if error.downcast_ref::<UnsupportedOperation>().is_some() => {
            Outcome::Unsupported
        }
        Err(error) => Outcome::Fail(error.to_string()),
    }
}

fn dist_to_shape(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let matrix = Matrix4::translation(100.0, 0.0, 0.0);
    let other = attempt!(backend.transform(&fixture.a, &matrix));
    let distance = attempt!(backend.dist_to_shape(&fixture.a, &other));
    if close(distance.distance, 90.0) {
        Outcome::Pass
    } else {
        Outcome::Fail(format!(
            "boxes 90 mm apart report distance {}",
            distance.distance
        ))
    }
}

fn global_tolerance(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let value = attempt!(backend.global_tolerance(&fixture.a, 1));
    if value.is_finite() && value > 0.0 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the box's global tolerance is {value}"))
    }
}

fn tolerance_in(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let pieces = attempt!(backend.tolerance_in(&fixture.a, 0.0, 1.0, ToleranceKind::All));
    if pieces.is_empty() {
        Outcome::Fail("no sub-shape has a tolerance in 0..1".to_string())
    } else {
        Outcome::Pass
    }
}

fn tolerance_over(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let pieces = attempt!(backend.tolerance_over(&fixture.a, 0.0, ToleranceKind::All));
    if pieces.is_empty() {
        Outcome::Fail("no sub-shape has a tolerance above zero".to_string())
    } else {
        Outcome::Pass
    }
}

fn shell_free_edges(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let mut faces = match box_faces(backend, fixture) {
        Ok(faces) => faces,
        Err(outcome) => return outcome,
    };
    // Drop one face so the shell is open: its boundary has four free edges.
    faces.pop();
    let shell = attempt!(backend.make_shell(&faces));
    let free = attempt!(backend.shell_free_edges(&shell));
    let count = attempt!(backend.count_sub_shapes(&free, "Edge"));
    if count >= 4 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the open shell has {count} free edge(s)"))
    }
}

fn is_inside(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let inside = attempt!(backend.is_inside(&fixture.a, Vector3::new(5.0, 5.0, 5.0), 1e-6, true));
    let outside =
        attempt!(backend.is_inside(&fixture.a, Vector3::new(50.0, 50.0, 50.0), 1e-6, true));
    if inside && !outside {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("is_inside centre={inside}, far point={outside}"))
    }
}

fn is_partner(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let same = attempt!(backend.is_partner(&fixture.a, &fixture.a));
    let different = attempt!(backend.is_partner(&fixture.a, &fixture.b));
    if same && !different {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("is_partner self={same}, two boxes={different}"))
    }
}

/// A 3×3 grid of points, planar in Z.
fn point_grid() -> Vec<Vec<Vector3>> {
    [0.0, 5.0, 10.0]
        .iter()
        .map(|y| {
            [0.0, 5.0, 10.0]
                .iter()
                .map(|x| Vector3::new(*x, *y, 0.0))
                .collect()
        })
        .collect()
}

fn make_bspline_edge(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let points = [
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(5.0, 0.0, 5.0),
        Vector3::new(10.0, 0.0, 0.0),
    ];
    let edge = attempt!(backend.make_bspline_edge(&points, false));
    match backend.element_kind(&edge) {
        Some(ElementKind::Edge) => Outcome::Pass,
        other => Outcome::Fail(format!("make_bspline_edge produced {other:?}")),
    }
}

fn make_bspline_poles(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let poles = [
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(3.0, 0.0, 5.0),
        Vector3::new(7.0, 0.0, -5.0),
        Vector3::new(10.0, 0.0, 0.0),
    ];
    let edge = attempt!(backend.make_bspline_poles(&poles, 3, false));
    match backend.element_kind(&edge) {
        Some(ElementKind::Edge) => Outcome::Pass,
        other => Outcome::Fail(format!("make_bspline_poles produced {other:?}")),
    }
}

fn to_nurbs(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let nurbs = attempt!(backend.to_nurbs(&fixture.a));
    if backend.is_valid(&nurbs) {
        Outcome::Pass
    } else {
        Outcome::Fail("the NURBS conversion is invalid".to_string())
    }
}

fn bspline_surface_interpolate(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let data = attempt!(backend.bspline_surface_interpolate(&point_grid()));
    if data.u_knots.is_empty() || data.v_knots.is_empty() {
        Outcome::Fail("the interpolated surface has no knots".to_string())
    } else {
        Outcome::Pass
    }
}

fn bspline_surface_face(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let face = attempt!(backend.bspline_surface_face(&point_grid()));
    match backend.element_kind(&face) {
        Some(ElementKind::Face) => Outcome::Pass,
        other => Outcome::Fail(format!("bspline_surface_face produced {other:?}")),
    }
}

fn face_curve_on_surface(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let Some(edge) = backend
        .elements(&wire, ElementKind::Edge)
        .into_iter()
        .next()
    else {
        return Outcome::Fail("the outer wire has no edges".to_string());
    };
    match attempt!(backend.face_curve_on_surface(face, &edge.shape)) {
        Some(data) if !data.knots.is_empty() => Outcome::Pass,
        Some(_) => Outcome::Fail("the 2D curve has no knots".to_string()),
        None => Outcome::Fail("the edge has no curve on the face".to_string()),
    }
}

fn face_validate(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let validated = attempt!(backend.face_validate(face));
    match backend.element_kind(&validated) {
        Some(ElementKind::Face) => Outcome::Pass,
        other => Outcome::Fail(format!("face_validate produced {other:?}")),
    }
}

fn bspline_edit(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let poles = vec![
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(3.0, 0.0, 5.0),
        Vector3::new(7.0, 0.0, -5.0),
        Vector3::new(10.0, 0.0, 0.0),
    ];
    let curve = match NurbsCurve::new(3, vec![0.0, 1.0], vec![4, 4], poles, vec![1.0; 4]) {
        Ok(curve) => curve,
        Err(_) => return Outcome::Fail("could not build the test curve".to_string()),
    };
    let edited = attempt!(backend.bspline_edit(&curve, &BsplineEdit::IncreaseDegree { degree: 4 }));
    if edited.degree() == 4 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("IncreaseDegree gave degree {}", edited.degree()))
    }
}

fn revolve(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let faces = backend.elements(&fixture.a, ElementKind::Face);
    let Some(face) = faces.first() else {
        return Outcome::Fail("the box has no face".to_string());
    };
    let solid = attempt!(backend.revolve(
        &face.shape,
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
        std::f64::consts::TAU,
    ));
    if backend.is_valid(&solid) {
        Outcome::Pass
    } else {
        Outcome::Fail("revolving a box face produced an invalid shape".to_string())
    }
}

fn chamfer(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let edges = backend.elements(&fixture.a, ElementKind::Edge);
    let Some(edge) = edges.first() else {
        return Outcome::Fail("the box has no edge".to_string());
    };
    let result = attempt!(backend.chamfer(&fixture.a, std::slice::from_ref(edge), 1.0, None));
    if !backend.is_valid(&result.shape) {
        return Outcome::Fail("the chamfered box is invalid".to_string());
    }
    let volume = volume_of(backend, &result.shape);
    if volume > 0.0 && volume < 1000.0 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the chamfered box has volume {volume}"))
    }
}

fn child_shapes_of_type(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let faces = attempt!(backend.child_shapes_of_type(&fixture.a, "Face", None));
    if faces.len() == 6 {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the box reports {} face children", faces.len()))
    }
}

fn general_fuse(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let (fused, pieces) =
        attempt!(backend.general_fuse(&[fixture.a.clone(), fixture.c.clone()], 0.0));
    if pieces.len() != 2 {
        return Outcome::Fail(format!(
            "expected one piece group per input, got {}",
            pieces.len()
        ));
    }
    match triangles(backend, &fused) {
        Ok(0) | Err(Outcome::Unsupported) => {
            Outcome::Fail("the general fuse produced no mesh".to_string())
        }
        Ok(_) => Outcome::Pass,
        Err(outcome) => outcome,
    }
}

fn make_shape_from_mesh(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    // A 10 mm cube as eight shared points and twelve triangles.
    let points = [
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(10.0, 0.0, 0.0),
        Vector3::new(10.0, 10.0, 0.0),
        Vector3::new(0.0, 10.0, 0.0),
        Vector3::new(0.0, 0.0, 10.0),
        Vector3::new(10.0, 0.0, 10.0),
        Vector3::new(10.0, 10.0, 10.0),
        Vector3::new(0.0, 10.0, 10.0),
    ];
    let facets: [[usize; 3]; 12] = [
        [0, 1, 2],
        [0, 2, 3],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ];
    let shape = attempt!(backend.make_shape_from_mesh(&points, &facets, 1e-6, false));
    match triangles(backend, &shape) {
        Ok(12) => {}
        Ok(count) => return Outcome::Fail(format!("expected 12 triangles, got {count}")),
        Err(outcome) => return outcome,
    }
    match backend.bounds(&shape) {
        None => Outcome::Unsupported,
        Some((min, max)) if close3(min, 0.0, 0.0, 0.0) && close3(max, 10.0, 10.0, 10.0) => {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!(
            "mesh bounds ({}, {}, {})..({}, {}, {})",
            min.x, min.y, min.z, max.x, max.y, max.z
        )),
    }
}

fn ancestors(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let faces = backend.elements(&fixture.a, ElementKind::Face);
    let Some(face) = faces.first() else {
        return Outcome::Unsupported;
    };
    let edges = backend.ancestors(&fixture.a, face, ElementKind::Edge);
    if edges.is_empty() {
        return Outcome::Unsupported;
    }
    if edges.len() != 4 {
        return Outcome::Fail(format!(
            "a box face should have four boundary edges, got {}",
            edges.len()
        ));
    }
    Outcome::Pass
}

fn continuity(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let faces = backend.elements(&fixture.a, ElementKind::Face);
    let Some(face) = faces.first() else {
        return Outcome::Unsupported;
    };
    let edges = backend.ancestors(&fixture.a, face, ElementKind::Edge);
    if edges.len() < 2 {
        return Outcome::Unsupported;
    }
    let mut adjacent = 0;
    for i in 0..edges.len() {
        for j in (i + 1)..edges.len() {
            if let Some(level) = backend.continuity(&fixture.a, &edges[i], &edges[j]) {
                if level != Continuity::C0 {
                    return Outcome::Fail(format!("a box corner reports {level:?}, not C0"));
                }
                adjacent += 1;
            }
        }
    }
    if adjacent == 0 {
        Outcome::Unsupported
    } else {
        Outcome::Pass
    }
}

fn reflect_lines(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    // The box outline seen along +z, matching `Shape.reflectLines(View(0,0,1),
    // OnShape=True)`: the defaults are origin position, +y up and "OutLine".
    let lines = attempt!(backend.reflect_lines(
        &fixture.a,
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        "OutLine",
        true,
        true,
    ));
    let edges = backend.elements(&lines, ElementKind::Edge);
    if edges.is_empty() {
        Outcome::Fail("reflect_lines produced no edges".to_string())
    } else {
        Outcome::Pass
    }
}

fn make_helix(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let helix = attempt!(backend.make_helix(1.0, 4.0, 2.0, 0.0, false));
    if !backend.is_valid(&helix) {
        return Outcome::Fail("the helix edge is not valid".to_string());
    }
    match backend.bounds(&helix) {
        Some((min, max))
            if close(min.z, 0.0) && close(max.z, 4.0) && (max.x - 2.0).abs() < 0.01 =>
        {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!("helix z {}..{}, xmax {}", min.z, max.z, max.x)),
        None => Outcome::Unsupported,
    }
}

fn make_thread(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let thread = attempt!(backend.make_thread(1.0, 0.5, 4.0, 2.0));
    if !backend.is_valid(&thread) {
        return Outcome::Fail("the thread solid is not valid".to_string());
    }
    match triangles(backend, &thread) {
        Ok(0) | Err(Outcome::Unsupported) => {
            Outcome::Fail("the thread produced no mesh".to_string())
        }
        Ok(_) => Outcome::Pass,
        Err(outcome) => outcome,
    }
}

fn fillet_variable(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    // Round every box edge with a 1 -> 2 mm radius law.
    let edges: Vec<Shape> = backend
        .elements(&fixture.a, ElementKind::Edge)
        .into_iter()
        .map(|edge| edge.shape)
        .collect();
    if edges.is_empty() {
        return Outcome::Unsupported;
    }
    let starts = vec![1.0; edges.len()];
    let ends = vec![2.0; edges.len()];
    let result = attempt!(backend.fillet_variable(&fixture.a, &edges, &starts, &ends));
    if !backend.is_valid(&result) {
        return Outcome::Fail("the variable fillet is not valid".to_string());
    }
    match triangles(backend, &result) {
        Ok(count) if count > 12 => Outcome::Pass,
        Ok(count) => Outcome::Fail(format!("expected a filleted mesh, got {count} triangles")),
        Err(outcome) => outcome,
    }
}

fn make_face_on_surface(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Unsupported;
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let Some(SurfaceData::Plane {
        origin,
        normal,
        x_dir,
        ..
    }) = backend.surface_data(face)
    else {
        return Outcome::Unsupported;
    };
    let spec = SurfaceSpec::Plane {
        origin,
        normal,
        x_dir,
        direct: true,
    };
    let rebuilt = attempt!(backend.make_face_on_surface(&spec, &[wire]));
    let Some((min, max)) = backend.bounds(&rebuilt) else {
        return Outcome::Unsupported;
    };
    match backend.bounds(face) {
        Some((fmin, fmax))
            if close3(min, fmin.x, fmin.y, fmin.z) && close3(max, fmax.x, fmax.y, fmax.z) =>
        {
            Outcome::Pass
        }
        Some(_) => Outcome::Fail("the rebuilt face does not match the source bounds".to_string()),
        None => Outcome::Unsupported,
    }
}

fn make_face_on_band(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let spec = SurfaceSpec::Plane {
        origin: Vector3::new(0.0, 0.0, 0.0),
        normal: Vector3::new(0.0, 0.0, 1.0),
        x_dir: Vector3::new(1.0, 0.0, 0.0),
        direct: true,
    };
    let face = attempt!(backend.make_face_on_band(&spec, 0.0, 10.0, 0.0, 10.0));
    match backend.bounds(&face) {
        Some((min, max)) if close3(min, 0.0, 0.0, 0.0) && close3(max, 10.0, 10.0, 0.0) => {
            Outcome::Pass
        }
        Some((min, max)) => Outcome::Fail(format!(
            "band bounds ({}, {}, {})..({}, {}, {})",
            min.x, min.y, min.z, max.x, max.y, max.z
        )),
        None => Outcome::Unsupported,
    }
}

fn is_valid(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if backend.is_valid(&fixture.a) {
        Outcome::Pass
    } else {
        Outcome::Fail("the 10 mm box is not valid".to_string())
    }
}

fn same_shape(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if !backend.same_shape(&fixture.a, &fixture.a) {
        return Outcome::Fail("a shape is not the same as itself".to_string());
    }
    if backend.same_shape(&fixture.a, &fixture.b) {
        return Outcome::Fail("two independently built boxes are the same entity".to_string());
    }
    Outcome::Pass
}

fn save_shape(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if backend.save_shape(&fixture.a).is_empty() {
        Outcome::Unsupported
    } else {
        Outcome::Pass
    }
}

fn load_shape(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let bytes = backend.save_shape(&fixture.a);
    if bytes.is_empty() {
        return Outcome::Unsupported;
    }
    let Some(shape) = backend.load_shape(&bytes) else {
        return Outcome::Unsupported;
    };
    match triangles(backend, &shape) {
        Ok(12) => Outcome::Pass,
        Ok(count) => Outcome::Fail(format!("expected 12 triangles, got {count}")),
        Err(outcome) => outcome,
    }
}

fn step_bytes(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let step = attempt!(backend.step_bytes(&fixture.a));
    if step.starts_with(b"ISO-10303-21") {
        Outcome::Pass
    } else {
        Outcome::Fail("STEP output lacks the ISO-10303-21 header".to_string())
    }
}

fn from_step_bytes(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let step = attempt!(backend.step_bytes(&fixture.a));
    let shape = attempt!(backend.from_step_bytes(&step));
    match triangles(backend, &shape) {
        Ok(12) => Outcome::Pass,
        Ok(count) => Outcome::Fail(format!("expected 12 triangles, got {count}")),
        Err(outcome) => outcome,
    }
}

fn iges_bytes(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let bytes = attempt!(backend.iges_bytes(&fixture.a));
    if bytes.is_empty() {
        Outcome::Fail("IGES output is empty".to_string())
    } else {
        Outcome::Pass
    }
}

fn bounds(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.bounds(&fixture.a) {
        None => Outcome::Unsupported,
        Some((min, max)) => {
            if close3(min, 0.0, 0.0, 0.0) && close3(max, 10.0, 10.0, 10.0) {
                Outcome::Pass
            } else {
                Outcome::Fail(format!(
                    "bounds ({}, {}, {})..({}, {}, {})",
                    min.x, min.y, min.z, max.x, max.y, max.z
                ))
            }
        }
    }
}

fn optimal_bounds(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.optimal_bounds(&fixture.a, false, false) {
        None => Outcome::Unsupported,
        Some((min, max)) => {
            if close3(min, 0.0, 0.0, 0.0) && close3(max, 10.0, 10.0, 10.0) {
                Outcome::Pass
            } else {
                Outcome::Fail("optimal_bounds disagrees with bounds".to_string())
            }
        }
    }
}

fn mass_properties(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.mass_properties(&fixture.a) {
        None => Outcome::Unsupported,
        Some(mass) => {
            if close(mass.volume, 1000.0)
                && close(mass.area, 600.0)
                && close3(mass.center_of_mass, 5.0, 5.0, 5.0)
            {
                Outcome::Pass
            } else {
                Outcome::Fail(format!(
                    "volume {}, area {}, centre {}",
                    mass.volume, mass.area, mass.center_of_mass.x
                ))
            }
        }
    }
}

fn center_of_mass(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.center_of_mass(&fixture.a) {
        None => Outcome::Unsupported,
        Some(centre) if close3(centre, 5.0, 5.0, 5.0) => Outcome::Pass,
        Some(centre) => Outcome::Fail(format!("centre of mass {}", centre.x)),
    }
}

fn static_moments(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.static_moments(&fixture.a) {
        None => Outcome::Unsupported,
        Some([x, y, z]) if close(x, 5000.0) && close(y, 5000.0) && close(z, 5000.0) => {
            Outcome::Pass
        }
        Some(moments) => Outcome::Fail(format!("static moments {moments:?}")),
    }
}

fn inertia_matrix(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if backend.inertia_matrix(&fixture.a).is_some() {
        Outcome::Pass
    } else {
        Outcome::Unsupported
    }
}

fn principal_properties(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if backend.principal_properties(&fixture.a).is_some() {
        Outcome::Pass
    } else {
        Outcome::Unsupported
    }
}

fn shape_type(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.shape_type(&fixture.a) {
        None => Outcome::Unsupported,
        Some("Solid") => Outcome::Pass,
        Some(other) => Outcome::Fail(format!("shape_type {other}")),
    }
}

fn element_kind(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.element_kind(&fixture.a) {
        None => Outcome::Unsupported,
        Some(ElementKind::Solid) => Outcome::Pass,
        Some(other) => Outcome::Fail(format!("element_kind {other:?}")),
    }
}

fn surface_type(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Unsupported;
    };
    match backend.surface_type(face) {
        None => Outcome::Unsupported,
        Some(name) if name == "Part::GeomPlane" => Outcome::Pass,
        Some(name) => Outcome::Fail(format!("surface_type {name}")),
    }
}

fn surface_data(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Unsupported;
    };
    if backend.surface_data(face).is_some() {
        Outcome::Pass
    } else {
        Outcome::Unsupported
    }
}

fn outer_wire(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Unsupported;
    };
    if backend.outer_wire(face).is_some() {
        Outcome::Pass
    } else {
        Outcome::Unsupported
    }
}

fn vertex_point(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(vertex) = &fixture.vertex else {
        return Outcome::Unsupported;
    };
    match backend.vertex_point(vertex) {
        Some(point) if point.x.is_finite() && point.y.is_finite() && point.z.is_finite() => {
            Outcome::Pass
        }
        Some(_) => Outcome::Fail("vertex point is not finite".to_string()),
        None => Outcome::Unsupported,
    }
}

fn clean(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if backend.clean(&fixture.a).is_some() {
        Outcome::Pass
    } else {
        Outcome::Unsupported
    }
}

fn refine(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    if backend.refine(&fixture.a).is_some() {
        Outcome::Pass
    } else {
        Outcome::Unsupported
    }
}

fn children(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let children = backend.children(&fixture.a);
    if children.is_empty() {
        return Outcome::Unsupported;
    }
    if children.len() != 1 {
        return Outcome::Fail(format!(
            "a solid's direct children should be one shell, got {}",
            children.len()
        ));
    }
    Outcome::Pass
}

fn count_sub_shapes(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let faces = attempt!(backend.count_sub_shapes(&fixture.a, "Face"));
    if faces != 6 {
        return Outcome::Fail(format!("expected 6 faces, got {faces}"));
    }
    let edges = attempt!(backend.count_sub_shapes(&fixture.a, "Edge"));
    if edges != 12 {
        return Outcome::Fail(format!("expected 12 edges, got {edges}"));
    }
    let vertices = attempt!(backend.count_sub_shapes(&fixture.a, "Vertex"));
    if vertices != 8 {
        return Outcome::Fail(format!("expected 8 vertices, got {vertices}"));
    }
    Outcome::Pass
}

fn curve_of(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Unsupported;
    };
    attempt!(backend.curve_of(edge));
    Outcome::Pass
}

fn is_equal(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match attempt!(backend.is_equal(&fixture.a, &fixture.a)) {
        true => Outcome::Pass,
        false => Outcome::Fail("a shape is not equal to itself".to_string()),
    }
}

fn is_degenerate(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Unsupported;
    };
    match attempt!(backend.is_degenerate(edge)) {
        false => Outcome::Pass,
        true => Outcome::Fail("a box edge reported degenerate".to_string()),
    }
}

fn is_closed(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(edge) = &fixture.edge else {
        return Outcome::Unsupported;
    };
    attempt!(backend.is_closed(edge));
    Outcome::Pass
}

fn shape_tolerance(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match attempt!(backend.shape_tolerance(&fixture.a)) {
        tolerance if tolerance > 0.0 => Outcome::Pass,
        _ => Outcome::Fail("shape tolerance is not positive".to_string()),
    }
}

fn shape_hash(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let first = attempt!(backend.shape_hash(&fixture.a));
    let second = attempt!(backend.shape_hash(&fixture.a));
    if first == second {
        Outcome::Pass
    } else {
        Outcome::Fail("shape_hash is not stable for one shape".to_string())
    }
}

fn brep_string(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match attempt!(backend.brep_string(&fixture.a)) {
        text if text.is_empty() => Outcome::Fail("brep_string is empty".to_string()),
        _ => Outcome::Pass,
    }
}

fn orientation(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    match backend.orientation(&fixture.a) {
        None => Outcome::Unsupported,
        Some("Forward") => Outcome::Pass,
        Some(other) => Outcome::Fail(format!("orientation {other}")),
    }
}

fn reversed(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    attempt!(backend.reversed(&fixture.a));
    Outcome::Pass
}

fn common(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let result = attempt!(backend.common(&fixture.a, &fixture.c, 0.0));
    match triangles(backend, &result.shape) {
        Ok(0) | Err(Outcome::Unsupported) => Outcome::Fail("common produced no mesh".to_string()),
        Ok(_) => Outcome::Pass,
        Err(outcome) => outcome,
    }
}

fn make_compound(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    attempt!(backend.make_compound(&[fixture.a.clone(), fixture.c.clone()]));
    Outcome::Pass
}

fn make_sphere(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    attempt!(backend.make_sphere(5.0, Vector3::new(0.0, 0.0, 0.0)));
    Outcome::Pass
}

fn make_cylinder(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    attempt!(backend.make_cylinder(
        5.0,
        10.0,
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
    ));
    Outcome::Pass
}

fn make_cone(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    attempt!(backend.make_cone(
        5.0,
        2.0,
        10.0,
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
    ));
    Outcome::Pass
}

fn make_vertex(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    attempt!(backend.make_vertex(Vector3::new(1.0, 2.0, 3.0)));
    Outcome::Pass
}

fn copy_shape(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    attempt!(backend.copy_shape(&fixture.a));
    Outcome::Pass
}

fn extrude(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Unsupported;
    };
    let shape = attempt!(backend.extrude(face, Vector3::new(0.0, 0.0, 5.0)));
    match triangles(backend, &shape) {
        Ok(0) | Err(Outcome::Unsupported) => Outcome::Fail("extrude produced no mesh".to_string()),
        Ok(_) => Outcome::Pass,
        Err(outcome) => outcome,
    }
}

/// A clone of the box for checks that mutate tolerances in place.
fn clone_of(backend: &dyn GeometryBackend, shape: &Shape) -> Result<Shape, Outcome> {
    classify(backend.copy_shape(shape))
}

fn make_offset(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    // `make_offset` offsets a face or a wire (the solid form is a separate op).
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let shape = attempt!(backend.make_offset(face, -1.0, 0));
    if backend.is_valid(&shape) {
        Outcome::Pass
    } else {
        Outcome::Fail("the offset box is invalid".to_string())
    }
}

fn make_thickness(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let shape = attempt!(backend.make_thickness(&fixture.a, &[], 1.0, 0.01));
    if backend.is_valid(&shape) {
        Outcome::Pass
    } else {
        Outcome::Fail("the hollowed box is invalid".to_string())
    }
}

fn make_faces(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let made = attempt!(backend.make_faces(std::slice::from_ref(&wire)));
    match backend.element_kind(&made) {
        Some(ElementKind::Face) | Some(ElementKind::Shell) => Outcome::Pass,
        other => Outcome::Fail(format!("make_faces produced {other:?}")),
    }
}

fn make_comp_solid(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    // Two disjoint boxes, so the comp-solid has two independent solids.
    let moved = attempt!(backend.transform(&fixture.c, &Matrix4::translation(20.0, 0.0, 0.0),));
    let made = attempt!(backend.make_comp_solid(&[fixture.a.clone(), moved]));
    match backend.shape_type(&made) {
        Some("CompSolid") => Outcome::Pass,
        other => Outcome::Fail(format!("make_comp_solid produced {other:?}")),
    }
}

fn make_shell_from_wires(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let made = attempt!(backend.make_shell_from_wires(std::slice::from_ref(&wire)));
    match backend.element_kind(&made) {
        Some(ElementKind::Shell) | Some(ElementKind::Face) => Outcome::Pass,
        other => Outcome::Fail(format!("make_shell_from_wires produced {other:?}")),
    }
}

fn add_wire_to_face(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    // A face that belongs to a solid is frozen, and `BRep_Builder::Add` throws
    // `TopoDS_FrozenShape` on it. Build a free face first, as a caller adding a
    // hole to a standalone face would.
    let free = attempt!(backend.make_face(std::slice::from_ref(&wire)));
    let made = attempt!(backend.add_wire_to_face(&free, &wire));
    match backend.element_kind(&made) {
        Some(ElementKind::Face) => Outcome::Pass,
        other => Outcome::Fail(format!("add_wire_to_face produced {other:?}")),
    }
}

fn defeature(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let shape = attempt!(backend.defeature(&fixture.a, std::slice::from_ref(face)));
    if backend.is_valid(&shape) {
        Outcome::Pass
    } else {
        Outcome::Fail("the defeaturing result is invalid".to_string())
    }
}

fn project(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let Some(normal) = backend.planar_normal(face) else {
        return Outcome::Unsupported;
    };
    let tool = attempt!(backend.transform(
        &wire,
        &Matrix4::translation(normal.x * 10.0, normal.y * 10.0, normal.z * 10.0),
    ));
    let shape = attempt!(backend.project(face, std::slice::from_ref(&tool)));
    if backend.is_valid(&shape) {
        Outcome::Pass
    } else {
        Outcome::Fail("the projection is invalid".to_string())
    }
}

fn project_shape(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let Some(face) = &fixture.face else {
        return Outcome::Fail("the fixture has no face".to_string());
    };
    let Some(wire) = backend.outer_wire(face) else {
        return Outcome::Unsupported;
    };
    let Some(normal) = backend.planar_normal(face) else {
        return Outcome::Unsupported;
    };
    let tool = attempt!(backend.transform(
        &wire,
        &Matrix4::translation(normal.x * 10.0, normal.y * 10.0, normal.z * 10.0),
    ));
    let shape = attempt!(backend.project_shape(face, &tool, normal, true));
    if backend.is_valid(&shape) {
        Outcome::Pass
    } else {
        Outcome::Fail("the parallel projection is invalid".to_string())
    }
}

fn null_shape(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let Some(shape) = backend.null_shape() else {
        return Outcome::Unsupported;
    };
    // The boundary must answer for a null shape without forwarding the empty
    // handle to a kernel accessor: after `occt-dist` r3 a null `ShapeType()`
    // raises `Standard_NullObject`, so a backend that forgot its `IsNull()`
    // check would abort here instead of returning `None`/`false`.
    if !backend.elements(&shape, ElementKind::Face).is_empty() {
        return Outcome::Fail("the null shape reports faces".to_string());
    }
    if backend.shape_type(&shape).is_some() {
        return Outcome::Fail("the null shape reports a shape type".to_string());
    }
    if backend.is_valid(&shape) {
        return Outcome::Fail("the null shape reports itself valid".to_string());
    }
    Outcome::Pass
}

fn limit_tolerance(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let shape = match clone_of(backend, &fixture.a) {
        Ok(shape) => shape,
        Err(outcome) => return outcome,
    };
    attempt!(backend.limit_tolerance(&shape, 1e-7, 1e-3, ToleranceKind::All));
    Outcome::Pass
}

fn fix_tolerance(backend: &dyn GeometryBackend, fixture: &Fixture) -> Outcome {
    let shape = match clone_of(backend, &fixture.a) {
        Ok(shape) => shape,
        Err(outcome) => return outcome,
    };
    attempt!(backend.fix_tolerance(&shape, 1e-7, ToleranceKind::All));
    Outcome::Pass
}

fn edge_center_of_curvature_at(backend: &dyn GeometryBackend, _fixture: &Fixture) -> Outcome {
    let cylinder = attempt!(backend.make_cylinder(
        5.0,
        10.0,
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
    ));
    let edges = backend.elements(&cylinder, ElementKind::Edge);
    let Some(circular) = edges.iter().find(|edge| {
        backend
            .edge_curvature_at(&edge.shape, 0.0)
            .map(|curvature| curvature.abs() > 1e-9)
            .unwrap_or(false)
    }) else {
        return Outcome::Unsupported;
    };
    let center = attempt!(backend.edge_center_of_curvature_at(&circular.shape, 0.0));
    if center.x.is_finite() && center.y.is_finite() && center.z.is_finite() {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("the center of curvature is not finite: {center:?}"))
    }
}
