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

use ferrocad_geom::{
    ElementKind, ElementRef, GeomError, GeometryBackend, Shape, TessellationOptions,
    UnsupportedOperation,
};
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};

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
    ("outer_wire", outer_wire),
    ("vertex_point", vertex_point),
    ("clean", clean),
    ("refine", refine),
    ("children", children),
    ("count_sub_shapes", count_sub_shapes),
    ("curve_of", curve_of),
    ("is_equal", is_equal),
    ("is_valid", is_valid),
    ("same_shape", same_shape),
    ("is_degenerate", is_degenerate),
    ("is_closed", is_closed),
    ("shape_tolerance", shape_tolerance),
    ("shape_hash", shape_hash),
    ("brep_string", brep_string),
    ("orientation", orientation),
    ("reversed", reversed),
    ("common", common),
    ("make_compound", make_compound),
    ("make_sphere", make_sphere),
    ("make_cylinder", make_cylinder),
    ("make_cone", make_cone),
    ("make_vertex", make_vertex),
    ("copy_shape", copy_shape),
    ("extrude", extrude),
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
