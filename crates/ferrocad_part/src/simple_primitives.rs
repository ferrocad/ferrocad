//! The six simple `Part::*` object types that wrap the existing shape verbs.
//!
//! Upstream registers `Part::Vertex`, `Part::Line`, `Part::Circle`,
//! `Part::Ellipse`, `Part::Polygon` and `Part::Plane` beside `Part::Box` in
//! `PrimitiveFeature.cpp` / `FeaturePartPolygon.cpp`. Each is a parametric object
//! whose `execute` rebuilds its `Shape` from a handful of properties, exactly as
//! [`Part::Box`](crate::BOX_TYPE) does:
//!
//! | Type | Properties | Built from |
//! | --- | --- | --- |
//! | `Part::Vertex` | `X`, `Y`, `Z` | `makeVertex` |
//! | `Part::Line` | `X1`…`Z2` | `LineSegment` → `makeEdge` |
//! | `Part::Circle` | `Radius`, `Angle1`, `Angle2` | `Circle`/`Arc` → `makeEdge` |
//! | `Part::Ellipse` | `MajorRadius`, `MinorRadius`, `Angle1`, `Angle2` | `Ellipse`/`EllipticalArc` → `makeEdge` |
//! | `Part::Polygon` | `Nodes`, `Close` | `makePolygon`'s polygon + `makeWire` |
//! | `Part::Plane` | `Length`, `Width` | four corners → `makeWire` → `makeFace` |
//!
//! Lengths and radii are `App::PropertyLength`-style quantities (the same
//! [`Property::Quantity`] [`length`] emits) and the two angles are degree
//! quantities, which is what the `.FCStd` writer infers from the unit signature.
//! The polygon nodes are an `App::PropertyVectorList`.
//!
//! The rebuild follows the upstream object semantics:
//!
//! - a coincident line endpoint pair, a degenerate radius, a zero angle sweep,
//!   a minor radius above the major one, a non-positive plane extent and a
//!   polygon with too few nodes all leave the object **invalid** rather than
//!   throwing;
//! - `Angle1`/`Angle2` spanning a full turn build a closed circle/ellipse,
//!   anything else an `Arc`/`EllipticalArc` edge;
//! - `Placement` is baked into the stored shape, matching [`Part::Box`](crate::BOX_TYPE).
//!
//! The `Part::Plane` face is built on the `(0, 0)` corner and extends to
//! `(Length, Width)`, exactly as upstream's `BRepBuilderAPI_MakeFace` with the
//! `(0, L, 0, W)` parameter rectangle: it is **not** centred on the origin.

use std::sync::Arc;

use ferrocad_core::object_registry::{self, ObjectType};
use ferrocad_core::{Document, ObjectId, Property, Quantity, Unit, prop_status};
use ferrocad_curves::{
    Circle, EdgeCurve, Ellipse, EllipticalArc, LineSegment, TOLERANCE,
};
use ferrocad_geom::Shape;
use ferrocad_types::{Placement, Vector3};

use crate::{ShapeProperty, backend, float_property, length, make_shape_property};

/// `Part::Vertex`: one point at `(X, Y, Z)`.
pub(crate) const VERTEX_TYPE: &str = "Part::Vertex";
/// `Part::Line`: one straight edge between two points.
pub(crate) const LINE_TYPE: &str = "Part::Line";
/// `Part::Circle`: a full circle or a circular arc.
pub(crate) const CIRCLE_TYPE: &str = "Part::Circle";
/// `Part::Ellipse`: a full ellipse or an elliptical arc.
pub(crate) const ELLIPSE_TYPE: &str = "Part::Ellipse";
/// `Part::Polygon`: a wire through a list of nodes.
pub(crate) const POLYGON_TYPE: &str = "Part::Polygon";
/// `Part::Plane`: a rectangular planar face.
pub(crate) const PLANE_TYPE: &str = "Part::Plane";

/// The angular tolerance for the "zero sweep" and "full turn" decisions, in
/// degrees (the unit the properties carry).
const SWEEP_TOLERANCE: f64 = 1e-9;

/// Register the six simple primitives (called from [`crate::register`]).
pub(crate) fn register() {
    object_registry::register(VERTEX_TYPE, Arc::new(VertexPrimitive));
    object_registry::register(LINE_TYPE, Arc::new(LinePrimitive));
    object_registry::register(CIRCLE_TYPE, Arc::new(CirclePrimitive));
    object_registry::register(ELLIPSE_TYPE, Arc::new(EllipsePrimitive));
    object_registry::register(POLYGON_TYPE, Arc::new(PolygonPrimitive));
    object_registry::register(PLANE_TYPE, Arc::new(PlanePrimitive));
}

/// A degree quantity, as an `App::PropertyAngle` stores it.
fn angle(value: f64) -> Property {
    let degree = Unit::parse("deg").expect("'deg' is a known unit");
    Property::Quantity(Quantity::new(value, degree))
}

/// Read an angle property in degrees.
///
/// A degree quantity normalises to degrees, so [`Quantity::value_in`] is the
/// identity for the values this module writes; a plain float is accepted too so
/// a script can assign `obj.Angle1 = 45` without a unit.
fn degrees_property(doc: &Document, id: ObjectId, name: &str, default: f64) -> f64 {
    let degree = Unit::parse("deg").expect("'deg' is a known unit");
    doc.object(id)
        .and_then(|object| object.properties.get(name))
        .and_then(|value| match value {
            Property::Quantity(value) => Some(value.value_in(degree)),
            Property::Float(value) => Some(*value),
            Property::Integer(value) => Some(*value as f64),
            _ => None,
        })
        .unwrap_or(default)
}

/// Read a vector-list property, or an empty list when it is absent/another kind.
fn vector_list_property(doc: &Document, id: ObjectId, name: &str) -> Vec<Vector3> {
    doc.object(id)
        .and_then(|object| object.properties.get(name))
        .and_then(|value| match value {
            Property::VectorList(values) => Some(values.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The object's `Placement`, if it has one.
fn placement_property(doc: &Document, id: ObjectId) -> Option<Placement> {
    match doc
        .object(id)
        .and_then(|object| object.properties.get("Placement"))
    {
        Some(Property::Placement(placement)) => Some(*placement),
        _ => None,
    }
}

/// Bake `placement` into `shape` and store it as the object's `Shape`.
fn store(doc: &mut Document, id: ObjectId, shape: Shape, placement: Option<Placement>) {
    let shape = match placement {
        Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
        None => shape,
    };
    doc.set_property_raw(id, "Shape", make_shape_property(ShapeProperty::new(shape)));
}

/// The shared `Part::Feature` tail of every primitive's properties.
fn with_feature_properties(
    mut own: Vec<(String, Property, u32)>,
) -> Vec<(String, Property, u32)> {
    own.push((
        "Placement".to_string(),
        Property::Placement(Placement::identity()),
        prop_status::NONE,
    ));
    own.push((
        "Shape".to_string(),
        make_shape_property(ShapeProperty::empty()),
        prop_status::NONE,
    ));
    own
}

// ---------------------------------------------------------------------------
// Part::Vertex
// ---------------------------------------------------------------------------

struct VertexPrimitive;

impl ObjectType for VertexPrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            ("X".to_string(), length(0.0), prop_status::NONE),
            ("Y".to_string(), length(0.0), prop_status::NONE),
            ("Z".to_string(), length(0.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Vertex".to_string(), format!("Part vertex {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (x, y, z, placement) = {
            if doc.object(id).is_none() {
                return;
            }
            (
                float_property(doc, id, "X", 0.0),
                float_property(doc, id, "Y", 0.0),
                float_property(doc, id, "Z", 0.0),
                placement_property(doc, id),
            )
        };
        let shape = match backend().make_vertex(Vector3::new(x, y, z)) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        store(doc, id, shape, placement);
    }
}

// ---------------------------------------------------------------------------
// Part::Line
// ---------------------------------------------------------------------------

struct LinePrimitive;

impl ObjectType for LinePrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            ("X1".to_string(), length(0.0), prop_status::NONE),
            ("Y1".to_string(), length(0.0), prop_status::NONE),
            ("Z1".to_string(), length(0.0), prop_status::NONE),
            ("X2".to_string(), length(0.0), prop_status::NONE),
            ("Y2".to_string(), length(0.0), prop_status::NONE),
            ("Z2".to_string(), length(1.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Line".to_string(), format!("Part line {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (start, end, placement) = {
            if doc.object(id).is_none() {
                return;
            }
            let start = Vector3::new(
                float_property(doc, id, "X1", 0.0),
                float_property(doc, id, "Y1", 0.0),
                float_property(doc, id, "Z1", 0.0),
            );
            let end = Vector3::new(
                float_property(doc, id, "X2", 0.0),
                float_property(doc, id, "Y2", 0.0),
                float_property(doc, id, "Z2", 1.0),
            );
            (start, end, placement_property(doc, id))
        };
        // `LineSegment::new` rejects coincident endpoints (a zero-length line).
        let segment = match LineSegment::new(start, end) {
            Ok(segment) => segment,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        let shape = match backend().make_edge(&EdgeCurve::LineSegment(segment)) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        store(doc, id, shape, placement);
    }
}

// ---------------------------------------------------------------------------
// Part::Circle / Part::Ellipse
// ---------------------------------------------------------------------------

/// Whether a degree sweep is a full turn (and so builds the closed conic).
fn is_full_turn(sweep: f64) -> bool {
    sweep.abs() >= 360.0 - SWEEP_TOLERANCE
}

/// Whether a degree sweep is empty.
fn is_zero_sweep(sweep: f64) -> bool {
    sweep.abs() <= SWEEP_TOLERANCE
}

fn circle_edge(radius: f64, angle1: f64, angle2: f64) -> Result<Shape, String> {
    let circle = Circle::new(Vector3::zero(), Vector3::new(0.0, 0.0, 1.0), radius)
        .map_err(|error| format!("Part::Circle: {error}"))?;
    let sweep = angle2 - angle1;
    if is_zero_sweep(sweep) {
        return Err("Part::Circle: zero angular sweep".to_string());
    }
    let curve = if is_full_turn(sweep) {
        EdgeCurve::Circle(circle)
    } else {
        EdgeCurve::Arc(
            ferrocad_curves::Arc::new(circle, angle1.to_radians(), angle2.to_radians())
                .map_err(|error| format!("Part::Circle: {error}"))?,
        )
    };
    backend()
        .make_edge(&curve)
        .map_err(|error| format!("Part::Circle: {error}"))
}

struct CirclePrimitive;

impl ObjectType for CirclePrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            ("Radius".to_string(), length(2.0), prop_status::NONE),
            ("Angle1".to_string(), angle(0.0), prop_status::NONE),
            ("Angle2".to_string(), angle(360.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Circle".to_string(), format!("Part circle {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (radius, angle1, angle2, placement) = {
            if doc.object(id).is_none() {
                return;
            }
            (
                float_property(doc, id, "Radius", 2.0),
                degrees_property(doc, id, "Angle1", 0.0),
                degrees_property(doc, id, "Angle2", 360.0),
                placement_property(doc, id),
            )
        };
        let shape = match circle_edge(radius, angle1, angle2) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        store(doc, id, shape, placement);
    }
}

fn ellipse_edge(
    major_radius: f64,
    minor_radius: f64,
    angle1: f64,
    angle2: f64,
) -> Result<Shape, String> {
    // Upstream rejects the reversed radii before constructing `gp_Elips`;
    // `Ellipse::new` would otherwise swap them.
    if minor_radius > major_radius {
        return Err("Part::Ellipse: minor radius greater than major radius".to_string());
    }
    if minor_radius <= TOLERANCE {
        return Err("Part::Ellipse: minor radius too small".to_string());
    }
    let ellipse = Ellipse::new(
        Vector3::zero(),
        Vector3::new(0.0, 0.0, 1.0),
        major_radius,
        minor_radius,
    )
    .map_err(|error| format!("Part::Ellipse: {error}"))?;
    let sweep = angle2 - angle1;
    if is_zero_sweep(sweep) {
        return Err("Part::Ellipse: zero angular sweep".to_string());
    }
    let curve = if is_full_turn(sweep) {
        EdgeCurve::Ellipse(ellipse)
    } else {
        EdgeCurve::EllipticalArc(
            EllipticalArc::new(ellipse, angle1.to_radians(), angle2.to_radians())
                .map_err(|error| format!("Part::Ellipse: {error}"))?,
        )
    };
    backend()
        .make_edge(&curve)
        .map_err(|error| format!("Part::Ellipse: {error}"))
}

struct EllipsePrimitive;

impl ObjectType for EllipsePrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            ("MajorRadius".to_string(), length(4.0), prop_status::NONE),
            ("MinorRadius".to_string(), length(4.0), prop_status::NONE),
            ("Angle1".to_string(), angle(0.0), prop_status::NONE),
            ("Angle2".to_string(), angle(360.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Ellipse".to_string(), format!("Part ellipse {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (major, minor, angle1, angle2, placement) = {
            if doc.object(id).is_none() {
                return;
            }
            (
                float_property(doc, id, "MajorRadius", 4.0),
                float_property(doc, id, "MinorRadius", 4.0),
                degrees_property(doc, id, "Angle1", 0.0),
                degrees_property(doc, id, "Angle2", 360.0),
                placement_property(doc, id),
            )
        };
        let shape = match ellipse_edge(major, minor, angle1, angle2) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        store(doc, id, shape, placement);
    }
}

// ---------------------------------------------------------------------------
// Part::Polygon
// ---------------------------------------------------------------------------

fn polygon_wire(points: &[Vector3], closed: bool) -> Result<Shape, String> {
    let curves = ferrocad_curves::polygon(points, closed)
        .map_err(|error| format!("Part::Polygon: {error}"))?;
    let mut edges = Vec::with_capacity(curves.len());
    for curve in &curves {
        edges.push(
            backend()
                .make_edge(curve)
                .map_err(|error| format!("Part::Polygon: {error}"))?,
        );
    }
    backend()
        .make_wire(&edges)
        .map_err(|error| format!("Part::Polygon: {error}"))
}

struct PolygonPrimitive;

impl ObjectType for PolygonPrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Nodes".to_string(),
                // Upstream's constructor seeds the list with one zero
                // `Base::Vector3d`; a lone node cannot build a wire, so the
                // fresh object is invalid until nodes are set.
                Property::VectorList(vec![Vector3::zero()]),
                prop_status::NONE,
            ),
            ("Close".to_string(), Property::Bool(false), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Polygon".to_string(), format!("Part polygon {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (points, closed, placement) = {
            if doc.object(id).is_none() {
                return;
            }
            let closed = matches!(
                doc.object(id)
                    .and_then(|object| object.properties.get("Close")),
                Some(Property::Bool(true))
            );
            (
                vector_list_property(doc, id, "Nodes"),
                closed,
                placement_property(doc, id),
            )
        };
        let shape = match polygon_wire(&points, closed) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        store(doc, id, shape, placement);
    }
}

// ---------------------------------------------------------------------------
// Part::Plane
// ---------------------------------------------------------------------------

fn plane_face(length: f64, width: f64) -> Result<Shape, String> {
    if !(length > TOLERANCE) {
        return Err("Part::Plane: length of plane too small".to_string());
    }
    if !(width > TOLERANCE) {
        return Err("Part::Plane: width of plane too small".to_string());
    }
    // Upstream's `BRepBuilderAPI_MakeFace(plane, 0, L, 0, W)` covers the
    // `(0, 0)`..`(L, W)` rectangle, so the face is not centred on the placement.
    let corners = [
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(length, 0.0, 0.0),
        Vector3::new(length, width, 0.0),
        Vector3::new(0.0, width, 0.0),
    ];
    let mut edges = Vec::with_capacity(4);
    for index in 0..4 {
        let segment = LineSegment::new(corners[index], corners[(index + 1) % 4])
            .map_err(|error| format!("Part::Plane: {error}"))?;
        edges.push(
            backend()
                .make_edge(&EdgeCurve::LineSegment(segment))
                .map_err(|error| format!("Part::Plane: {error}"))?,
        );
    }
    let wire = backend()
        .make_wire(&edges)
        .map_err(|error| format!("Part::Plane: {error}"))?;
    backend()
        .make_face(&[wire])
        .map_err(|error| format!("Part::Plane: {error}"))
}

struct PlanePrimitive;

impl ObjectType for PlanePrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            ("Length".to_string(), length(100.0), prop_status::NONE),
            ("Width".to_string(), length(100.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Plane".to_string(), format!("Part plane {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (length, width, placement) = {
            if doc.object(id).is_none() {
                return;
            }
            (
                float_property(doc, id, "Length", 100.0),
                float_property(doc, id, "Width", 100.0),
                placement_property(doc, id),
            )
        };
        let shape = match plane_face(length, width) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        store(doc, id, shape, placement);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::Document;
    use ferrocad_geom::ElementKind;
    use ferrocad_occt::OcctBackend;

    /// Compose Part with OCCT (as an application would).
    fn setup() {
        crate::register(Arc::new(OcctBackend::new()));
    }

    fn stored_shape(doc: &Document, id: ObjectId) -> Shape {
        crate::shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
            .unwrap()
            .shape()
            .expect("the primitive produced a shape")
    }

    fn edge_count(shape: &Shape) -> usize {
        backend().elements(shape, ElementKind::Edge).len()
    }

    #[test]
    fn registers_the_six_simple_part_types() {
        setup();
        for type_id in [
            VERTEX_TYPE,
            LINE_TYPE,
            CIRCLE_TYPE,
            ELLIPSE_TYPE,
            POLYGON_TYPE,
            PLANE_TYPE,
        ] {
            assert!(
                object_registry::is_registered(type_id),
                "{type_id} is not registered"
            );
        }
    }

    #[test]
    fn a_part_vertex_executes_into_one_vertex() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Vertex", VERTEX_TYPE);
        let object = doc.object(id).unwrap();
        assert_eq!(object.properties.get("X"), Some(&length(0.0)));
        assert_eq!(object.properties.get("Y"), Some(&length(0.0)));
        assert_eq!(object.properties.get("Z"), Some(&length(0.0)));
        assert!(
            crate::shape_of(object.properties.get("Shape").unwrap())
                .unwrap()
                .shape()
                .is_none(),
            "the shape is empty until the first recompute"
        );

        doc.set_property(id, "X", Property::Float(1.0)).unwrap();
        doc.set_property(id, "Y", Property::Float(2.0)).unwrap();
        doc.set_property(id, "Z", Property::Float(3.0)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().elements(&shape, ElementKind::Vertex).len(), 1);
        let point = backend().vertex_point(&shape).expect("a vertex point");
        assert!((point.x - 1.0).abs() < 1e-9);
        assert!((point.y - 2.0).abs() < 1e-9);
        assert!((point.z - 3.0).abs() < 1e-9);
    }

    #[test]
    fn a_simple_primitive_bakes_its_placement() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("PlacedVertex", VERTEX_TYPE);
        let placement = Placement {
            base: Vector3::new(5.0, 6.0, 7.0),
            rotation: ferrocad_types::Rotation::identity(),
        };
        doc.set_property(id, "Placement", Property::Placement(placement))
            .unwrap();
        doc.recompute().unwrap();
        let point = backend()
            .vertex_point(&stored_shape(&doc, id))
            .expect("a placed vertex point");
        assert!((point.x - 5.0).abs() < 1e-9);
        assert!((point.y - 6.0).abs() < 1e-9);
        assert!((point.z - 7.0).abs() < 1e-9);
    }

    #[test]
    fn a_part_line_executes_into_one_edge() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Line", LINE_TYPE);
        let object = doc.object(id).unwrap();
        assert_eq!(object.properties.get("X1"), Some(&length(0.0)));
        assert_eq!(object.properties.get("Z2"), Some(&length(1.0)));

        // The convention is that a fresh object is built on the first recompute
        // that sees a touched property (see the `Part::Box` test).
        doc.set_property(id, "X1", Property::Float(0.0)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(edge_count(&shape), 1);
        let mass = backend().mass_properties(&shape).expect("an edge has a length");
        assert!((mass.length - 1.0).abs() < 1e-9);
        // `curve_of` reports the basis line of a straight edge (the same thing
        // `Part.LineSegment.toShape().Curve` reads back), not a segment.
        match backend().curve_of(&shape).expect("a line has a curve") {
            EdgeCurve::Line(line) => {
                assert!(line.origin().distance(&Vector3::zero()) < 1e-9);
                assert!(
                    line.direction()
                        .distance(&Vector3::new(0.0, 0.0, 1.0))
                        < 1e-9
                );
            }
            other => panic!("expected the basis line, got {other:?}"),
        }
    }

    #[test]
    fn a_part_circle_executes_into_a_circle_edge() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Circle", CIRCLE_TYPE);
        let degree = Unit::parse("deg").expect("'deg' is a unit");
        let object = doc.object(id).unwrap();
        assert_eq!(object.properties.get("Radius"), Some(&length(2.0)));
        assert_eq!(
            object.properties.get("Angle1"),
            Some(&Property::Quantity(Quantity::new(0.0, degree)))
        );
        assert_eq!(
            object.properties.get("Angle2"),
            Some(&Property::Quantity(Quantity::new(360.0, degree)))
        );

        // Touch the object: a fresh object builds on the first recompute.
        doc.set_property(id, "Angle1", angle(0.0)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(edge_count(&shape), 1);
        match backend().curve_of(&shape).expect("a circle has a curve") {
            EdgeCurve::Circle(circle) => assert!((circle.radius() - 2.0).abs() < 1e-9),
            other => panic!("expected a full circle, got {other:?}"),
        }
        let mass = backend().mass_properties(&shape).expect("an edge has a length");
        assert!((mass.length - std::f64::consts::TAU * 2.0).abs() < 1e-6);
    }

    #[test]
    fn a_part_circle_with_an_angle_range_is_an_arc() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Arc", CIRCLE_TYPE);
        doc.set_property(id, "Angle2", angle(90.0)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        let mass = backend().mass_properties(&shape).expect("an edge has a length");
        assert!(
            (mass.length - std::f64::consts::FRAC_PI_2 * 2.0).abs() < 1e-6,
            "a quarter of a radius-2 circle is pi long, got {}",
            mass.length
        );
        match backend().curve_of(&shape).expect("an arc has a curve") {
            EdgeCurve::Arc(arc) => {
                assert!(arc.first().abs() < 1e-12);
                assert!((arc.last() - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
            }
            other => panic!("expected an arc, got {other:?}"),
        }
    }

    #[test]
    fn a_part_ellipse_executes_into_an_ellipse_edge() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Ellipse", ELLIPSE_TYPE);
        let degree = Unit::parse("deg").expect("'deg' is a unit");
        let object = doc.object(id).unwrap();
        assert_eq!(object.properties.get("MajorRadius"), Some(&length(4.0)));
        assert_eq!(object.properties.get("MinorRadius"), Some(&length(4.0)));
        assert_eq!(
            object.properties.get("Angle1"),
            Some(&Property::Quantity(Quantity::new(0.0, degree)))
        );

        doc.set_property(id, "MinorRadius", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(edge_count(&shape), 1);
        match backend().curve_of(&shape).expect("an ellipse has a curve") {
            EdgeCurve::Ellipse(ellipse) => {
                assert!((ellipse.major_radius() - 4.0).abs() < 1e-9);
                assert!((ellipse.minor_radius() - 2.0).abs() < 1e-9);
            }
            other => panic!("expected an ellipse, got {other:?}"),
        }
    }

    #[test]
    fn a_part_polygon_executes_into_a_wire() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Polygon", POLYGON_TYPE);
        let object = doc.object(id).unwrap();
        assert_eq!(
            object.properties.get("Nodes"),
            Some(&Property::VectorList(vec![Vector3::zero()]))
        );
        assert_eq!(object.properties.get("Close"), Some(&Property::Bool(false)));

        let nodes = vec![
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
            Vector3::new(1.0, 1.0, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
        ];
        doc.set_property(id, "Nodes", Property::VectorList(nodes))
            .unwrap();
        doc.set_property(id, "Close", Property::Bool(true)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(edge_count(&shape), 4);
        assert_eq!(backend().elements(&shape, ElementKind::Wire).len(), 1);
    }

    #[test]
    fn a_part_plane_executes_into_a_face() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Plane", PLANE_TYPE);
        let object = doc.object(id).unwrap();
        assert_eq!(object.properties.get("Length"), Some(&length(100.0)));
        assert_eq!(object.properties.get("Width"), Some(&length(100.0)));

        doc.set_property(id, "Length", Property::Float(2.0)).unwrap();
        doc.set_property(id, "Width", Property::Float(3.0)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().elements(&shape, ElementKind::Face).len(), 1);
        assert_eq!(edge_count(&shape), 4);
        let mass = backend().mass_properties(&shape).expect("a face has an area");
        assert!((mass.area - 6.0).abs() < 1e-6);
        // Upstream builds the rectangle from the (0, 0) corner, not centred. The
        // bounds pin that; the face's `CenterOfMass` is not filled by the seam.
        let (min, max) = backend().bounds(&shape).expect("a face has bounds");
        assert!(min.x.abs() < 1e-9);
        assert!(min.y.abs() < 1e-9);
        assert!(min.z.abs() < 1e-9);
        assert!((max.x - 2.0).abs() < 1e-9);
        assert!((max.y - 3.0).abs() < 1e-9);
        assert!(max.z.abs() < 1e-9);
    }

    #[test]
    fn a_zero_length_line_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("BadLine", LINE_TYPE);
        // The default line ends at (0, 0, 1); move it onto the start point.
        doc.set_property(id, "Z2", Property::Float(0.0)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_zero_sweep_circle_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("BadCircle", CIRCLE_TYPE);
        doc.set_property(id, "Angle2", angle(0.0)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn an_ellipse_with_a_minor_radius_above_the_major_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("BadEllipse", ELLIPSE_TYPE);
        doc.set_property(id, "MajorRadius", Property::Float(4.0))
            .unwrap();
        doc.set_property(id, "MinorRadius", Property::Float(5.0))
            .unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_plane_with_a_zero_extent_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("BadPlane", PLANE_TYPE);
        doc.set_property(id, "Length", Property::Float(0.0)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_polygon_with_too_few_nodes_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("BadPolygon", POLYGON_TYPE);
        // The default node list holds one zero node, so a bare polygon cannot
        // build a wire. Touch it so the first recompute runs.
        doc.set_property(id, "Close", Property::Bool(false)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);

        doc.set_property(
            id,
            "Nodes",
            Property::VectorList(vec![Vector3::zero(), Vector3::zero()]),
        )
        .unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn angle_tolerance_matches_the_curve_crate() {
        // The sweep decisions are in degrees, the curve constructors in radians;
        // keeping the two tolerances in the same order of magnitude avoids a
        // range that the object accepts but `Arc::new` rejects.
        assert!(SWEEP_TOLERANCE > ferrocad_curves::ANGULAR_TOLERANCE.to_degrees());
    }
}
