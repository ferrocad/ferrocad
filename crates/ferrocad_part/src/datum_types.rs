//! `Part::DatumLine`, `Part::DatumPoint` and `Part::LocalCoordinateSystem`.
//!
//! Upstream these are `App::Line`, `App::Point` and `App::LocalCoordinateSystem`
//! with `Part::AttachExtension` mixed in (`Datums.cpp:41-65`). Each is a document
//! object whose frame comes from the attachment engine rather than from editable
//! geometry, exactly like [`Part::DatumPlane`](crate::DATUM_PLANE_TYPE).
//!
//! # Attachment-driven position
//!
//! The attachment property set is **static** on all three types, the way
//! `Part::Part2DObject` carries it upstream. `execute` runs
//! [`attach::position_by_support`] first, so an active `MapMode` writes
//! `Placement` from `AttachmentSupport` + `AttachmentOffset` before the shape is
//! built; a `Deactivated` mode (the default) leaves the placement a script set.
//! The engine follows upstream's constructor choice:
//!
//! | Type | `AttacherType` |
//! | --- | --- |
//! | `Part::DatumLine` | `Attacher::AttachEngineLine` |
//! | `Part::DatumPoint` | `Attacher::AttachEnginePoint` |
//! | `Part::LocalCoordinateSystem` | `Attacher::AttachEngine3D` |
//!
//! # Geometry
//!
//! Upstream's base classes are infinite display datums; a FerroCAD datum owns a
//! finite `Shape` so it can be selected, hidden and exported, as
//! [`Part::DatumPlane`](crate::DATUM_PLANE_TYPE) already does with its square:
//!
//! - **`Part::DatumLine`** — one edge along the placement's local `Z`, centred on
//!   the placement origin and `Size` long (upstream's `BaseDirection` is `+Z`).
//! - **`Part::DatumPoint`** — one vertex at the placement origin. It has no
//!   `Size`.
//! - **`Part::LocalCoordinateSystem`** — a compound of three `Size`-long edges
//!   from the origin along the placement's local `X`, `Y` and `Z`.
//!
//! `Size` is a FerroCAD addition (the same trade [`Part::DatumPlane`] makes with
//! its square); it defaults to [`DEFAULT_SIZE`] millimetres and a non-positive
//! value marks the object invalid.
//!
//! The placement is baked into the stored geometry **and** recorded on the
//! `Shape` property, so `Shape.Placement` matches the object and the display hook
//! does not apply it twice.

use std::sync::Arc;

use ferrocad_core::object_registry::{self, BodyMembership, ObjectType};
use ferrocad_core::{Document, ObjectId, Property, prop_status};
use ferrocad_curves::{EdgeCurve, LineSegment};
use ferrocad_geom::Shape;
use ferrocad_types::{Placement, Vector3};

use crate::attach;
use crate::shape_property::{ShapeProperty, make_shape_property};

/// The registered object-type id (`Part::DatumLine`).
pub(crate) const DATUM_LINE_TYPE: &str = "Part::DatumLine";
/// The registered object-type id (`Part::DatumPoint`).
pub(crate) const DATUM_POINT_TYPE: &str = "Part::DatumPoint";
/// The registered object-type id (`Part::LocalCoordinateSystem`).
pub(crate) const LOCAL_COORDINATE_SYSTEM_TYPE: &str = "Part::LocalCoordinateSystem";

/// The default datum extent, in millimetres.
pub const DEFAULT_SIZE: f64 = 100.0;

/// Register the three datum types (called from [`crate::register`]).
pub(crate) fn register() {
    object_registry::register(DATUM_LINE_TYPE, Arc::new(DatumLine));
    object_registry::register(DATUM_POINT_TYPE, Arc::new(DatumPoint));
    object_registry::register(
        LOCAL_COORDINATE_SYSTEM_TYPE,
        Arc::new(LocalCoordinateSystem),
    );
}

/// The `Part::Feature` frame plus the static attachment property set.
fn with_attachment_properties(
    attacher: &str,
    size: bool,
    mut own: Vec<(String, Property, u32)>,
) -> Vec<(String, Property, u32)> {
    let mut properties = vec![(
        "Placement".to_string(),
        Property::Placement(Placement::identity()),
        prop_status::NONE,
    )];
    properties.extend(attach::attachment_properties(attacher));
    properties.append(&mut own);
    if size {
        properties.push((
            "Size".to_string(),
            crate::length(DEFAULT_SIZE),
            prop_status::NONE,
        ));
    }
    properties.push((
        "Shape".to_string(),
        make_shape_property(ShapeProperty::empty()),
        prop_status::OUTPUT | prop_status::READONLY,
    ));
    properties
}

/// UI group and documentation for a datum's attachment properties.
fn datum_meta(name: &str) -> Option<(String, String)> {
    if matches!(
        name,
        "AttachmentSupport"
            | "MapMode"
            | "MapPathParameter"
            | "AttachmentOffset"
            | "AttacherType"
            | "MapReversed"
    ) {
        return Some(("Attachment".to_string(), format!("Attachment {name}")));
    }
    Some(("Datum".to_string(), format!("Datum {name}")))
}

/// The object's `Placement`, or the identity when it is missing/mistyped.
fn placement_of(doc: &Document, id: ObjectId) -> Placement {
    match doc
        .object(id)
        .and_then(|object| object.properties.get("Placement"))
    {
        Some(Property::Placement(placement)) => *placement,
        _ => Placement::identity(),
    }
}

/// Run the attachment engine, reporting a mode that cannot be satisfied.
///
/// Upstream's `AttachExtension` executes before the object's own rebuild; a
/// failure makes the object invalid instead of leaving a stale placement.
/// Recording the base extension also gives the object the
/// `positionBySupport`/`changeAttacherType` methods in the Python binding.
fn attach_first(doc: &mut Document, id: ObjectId) -> Result<(), String> {
    if !attach::has_attachment(doc, id) {
        return Ok(());
    }
    doc.add_extension(id, attach::BASE_EXTENSION);
    attach::position_by_support(doc, id).map(|_| ())
}

/// Bake `local` at `placement` and store it as the object's `Shape`.
fn store_placed(doc: &mut Document, id: ObjectId, local: Shape, placement: Placement) {
    let shape = match crate::backend().place(&local, &placement) {
        Ok(shape) => shape,
        Err(_) => {
            doc.mark_invalid(id);
            return;
        }
    };
    doc.set_property_raw(
        id,
        "Shape",
        make_shape_property(ShapeProperty::with_placement(shape, placement)),
    );
}

/// One straight edge from `start` to `end` in local coordinates.
fn segment(start: Vector3, end: Vector3) -> Option<Shape> {
    let segment = LineSegment::new(start, end).ok()?;
    crate::backend()
        .make_edge(&EdgeCurve::LineSegment(segment))
        .ok()
}

/// The `Part::DatumLine` edge: local `Z` through the origin, `size` long.
fn line_edge(size: f64) -> Option<Shape> {
    if !(size > 0.0) {
        return None;
    }
    let half = size / 2.0;
    segment(
        Vector3::new(0.0, 0.0, -half),
        Vector3::new(0.0, 0.0, half),
    )
}

/// The `Part::LocalCoordinateSystem` axes: three edges from the origin.
fn axes(size: f64) -> Option<Shape> {
    if !(size > 0.0) {
        return None;
    }
    let origin = Vector3::zero();
    let mut edges = Vec::with_capacity(3);
    for end in [
        Vector3::new(size, 0.0, 0.0),
        Vector3::new(0.0, size, 0.0),
        Vector3::new(0.0, 0.0, size),
    ] {
        edges.push(segment(origin, end)?);
    }
    crate::backend().make_compound(&edges).ok()
}

// ---------------------------------------------------------------------------
// Part::DatumLine
// ---------------------------------------------------------------------------

struct DatumLine;

impl ObjectType for DatumLine {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_attachment_properties(attach::ATTACHER_LINE, true, Vec::new())
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        datum_meta(name)
    }

    /// A datum supports a body but never becomes its `Tip`.
    fn body_membership(&self) -> BodyMembership {
        BodyMembership::Support
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        if let Err(reason) = attach_first(doc, id) {
            doc.mark_invalid_with(id, reason);
            return;
        }
        let placement = placement_of(doc, id);
        let size = crate::float_property(doc, id, "Size", DEFAULT_SIZE);
        let Some(local) = line_edge(size) else {
            doc.mark_invalid(id);
            return;
        };
        store_placed(doc, id, local, placement);
    }
}

// ---------------------------------------------------------------------------
// Part::DatumPoint
// ---------------------------------------------------------------------------

struct DatumPoint;

impl ObjectType for DatumPoint {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_attachment_properties(attach::ATTACHER_POINT, false, Vec::new())
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        datum_meta(name)
    }

    fn body_membership(&self) -> BodyMembership {
        BodyMembership::Support
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        if let Err(reason) = attach_first(doc, id) {
            doc.mark_invalid_with(id, reason);
            return;
        }
        let placement = placement_of(doc, id);
        let local = match crate::backend().make_vertex(Vector3::zero()) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        store_placed(doc, id, local, placement);
    }
}

// ---------------------------------------------------------------------------
// Part::LocalCoordinateSystem
// ---------------------------------------------------------------------------

struct LocalCoordinateSystem;

impl ObjectType for LocalCoordinateSystem {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_attachment_properties(attach::ATTACHER_3D, true, Vec::new())
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        datum_meta(name)
    }

    fn body_membership(&self) -> BodyMembership {
        BodyMembership::Support
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        if let Err(reason) = attach_first(doc, id) {
            doc.mark_invalid_with(id, reason);
            return;
        }
        let placement = placement_of(doc, id);
        let size = crate::float_property(doc, id, "Size", DEFAULT_SIZE);
        let Some(local) = axes(size) else {
            doc.mark_invalid(id);
            return;
        };
        store_placed(doc, id, local, placement);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::object_registry;
    use ferrocad_occt::OcctBackend;
    use ferrocad_types::Rotation;

    fn setup() {
        crate::register(Arc::new(OcctBackend::new()));
    }

    fn shape_of(doc: &Document, id: ObjectId) -> Shape {
        let value = doc
            .object(id)
            .and_then(|object| object.properties.get("Shape"))
            .expect("the Shape property");
        crate::shape_of(value)
            .expect("a shape property")
            .shape()
            .expect("an executed shape")
            .clone()
    }

    fn bounds_of(doc: &Document, id: ObjectId) -> (Vector3, Vector3) {
        let shape = shape_of(doc, id);
        crate::backend().bounds(&shape).expect("bounds")
    }

    fn size_property(doc: &Document, id: ObjectId) -> Property {
        doc.object(id)
            .and_then(|object| object.properties.get("Size"))
            .cloned()
            .expect("the Size property")
    }

    #[test]
    fn the_three_datum_types_are_registered_with_their_attacher() {
        setup();
        for type_id in [
            DATUM_LINE_TYPE,
            DATUM_POINT_TYPE,
            LOCAL_COORDINATE_SYSTEM_TYPE,
        ] {
            assert!(
                object_registry::is_registered(type_id),
                "{type_id} is not registered"
            );
        }

        let mut doc = Document::new();

        let line = doc.add_object("DatumLine", DATUM_LINE_TYPE);
        let object = doc.object(line).unwrap();
        assert_eq!(
            object.properties.get("AttacherType"),
            Some(&Property::String(attach::ATTACHER_LINE.to_string()))
        );
        assert_eq!(
            object.properties.get("AttachmentSupport"),
            Some(&Property::LinkSubList(Vec::new()))
        );
        assert!(matches!(
            object.properties.get("MapMode"),
            Some(Property::Enumeration(choices, 0)) if choices.first().map(String::as_str) == Some(attach::MODE_DEACTIVATED)
        ));
        assert_eq!(
            object.properties.get("Placement"),
            Some(&Property::Placement(Placement::identity()))
        );
        assert!(matches!(
            size_property(&doc, line),
            Property::Quantity(quantity) if (quantity.value_mm() - DEFAULT_SIZE).abs() < 1e-9
        ));
        assert_eq!(
            size_property(&doc, line).type_name(),
            "App::PropertyLength"
        );
        assert!(matches!(
            object.properties.get("Shape"),
            Some(Property::Extension(_))
        ));

        let point = doc.add_object("DatumPoint", DATUM_POINT_TYPE);
        let object = doc.object(point).unwrap();
        assert_eq!(
            object.properties.get("AttacherType"),
            Some(&Property::String(attach::ATTACHER_POINT.to_string()))
        );
        assert!(
            object.properties.get("Size").is_none(),
            "a datum point has no extent"
        );
        assert!(matches!(
            object.properties.get("MapMode"),
            Some(Property::Enumeration(choices, 0)) if choices.first().map(String::as_str) == Some(attach::MODE_DEACTIVATED)
        ));

        let lcs = doc.add_object("LCS", LOCAL_COORDINATE_SYSTEM_TYPE);
        let object = doc.object(lcs).unwrap();
        assert_eq!(
            object.properties.get("AttacherType"),
            Some(&Property::String(attach::ATTACHER_3D.to_string()))
        );
        assert!(matches!(
            size_property(&doc, lcs),
            Property::Quantity(quantity) if (quantity.value_mm() - DEFAULT_SIZE).abs() < 1e-9
        ));
    }

    #[test]
    fn a_datum_point_executes_into_one_vertex_at_its_placement() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Point", DATUM_POINT_TYPE);
        doc.set_property(
            id,
            "Placement",
            Property::Placement(Placement::new(
                Vector3::new(1.0, 2.0, 3.0),
                Rotation::identity(),
            )),
        )
        .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let (min, max) = bounds_of(&doc, id);
        assert!(min.is_equal(&Vector3::new(1.0, 2.0, 3.0), 1e-9), "{min:?}");
        assert!(max.is_equal(&Vector3::new(1.0, 2.0, 3.0), 1e-9), "{max:?}");
    }

    #[test]
    fn a_datum_line_executes_along_local_z_through_the_placement() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Line", DATUM_LINE_TYPE);
        doc.set_property(
            id,
            "Placement",
            Property::Placement(Placement::new(
                Vector3::new(0.0, 0.0, 5.0),
                Rotation::identity(),
            )),
        )
        .unwrap();
        doc.set_property(id, "Size", crate::length(10.0)).unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let (min, max) = bounds_of(&doc, id);
        assert!(min.x.abs() < 1e-9 && max.x.abs() < 1e-9, "{min:?} {max:?}");
        assert!(min.y.abs() < 1e-9 && max.y.abs() < 1e-9, "{min:?} {max:?}");
        assert!((min.z - 0.0).abs() < 1e-9, "{min:?} {max:?}");
        assert!((max.z - 10.0).abs() < 1e-9, "{min:?} {max:?}");
    }

    #[test]
    fn a_local_coordinate_system_executes_into_three_axes() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("LCS", LOCAL_COORDINATE_SYSTEM_TYPE);
        doc.set_property(id, "Size", crate::length(10.0)).unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = shape_of(&doc, id);
        assert_eq!(crate::backend().children(&shape).len(), 3, "three axes");
        let (min, max) = crate::backend().bounds(&shape).unwrap();
        assert!(min.is_equal(&Vector3::zero(), 1e-9), "{min:?}");
        assert!(max.is_equal(&Vector3::new(10.0, 10.0, 10.0), 1e-9), "{max:?}");
    }

    #[test]
    fn an_active_map_mode_positions_a_datum_from_its_support() {
        setup();
        let mut doc = Document::new();
        let support = doc.add_object("SupportBox", crate::BOX_TYPE);
        doc.set_property(support, "Length", Property::Float(2.0))
            .unwrap();
        doc.set_property(support, "Width", Property::Float(2.0))
            .unwrap();
        doc.set_property(support, "Height", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();

        let id = doc.add_object("AttachedPoint", DATUM_POINT_TYPE);
        doc.set_property(
            id,
            "AttachmentSupport",
            Property::LinkSubList(vec![("SupportBox".to_string(), Vec::new())]),
        )
        .unwrap();
        doc.set_property(
            id,
            "MapMode",
            Property::Enumeration(vec!["CenterOfMass".to_string()], 0),
        )
        .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        // A 2 mm box at the origin has its centre of mass at (1, 1, 1).
        let (min, max) = bounds_of(&doc, id);
        assert!(min.is_equal(&Vector3::new(1.0, 1.0, 1.0), 1e-9), "{min:?}");
        assert!(max.is_equal(&Vector3::new(1.0, 1.0, 1.0), 1e-9), "{max:?}");
    }

    #[test]
    fn an_active_map_mode_without_a_support_marks_the_datum_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("UnsupportedLine", DATUM_LINE_TYPE);
        doc.set_property(
            id,
            "MapMode",
            Property::Enumeration(vec!["ObjectX".to_string()], 0),
        )
        .unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_datum_with_no_extent_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let line = doc.add_object("EmptyLine", DATUM_LINE_TYPE);
        doc.set_property(line, "Size", crate::length(0.0)).unwrap();
        let lcs = doc.add_object("EmptyLCS", LOCAL_COORDINATE_SYSTEM_TYPE);
        doc.set_property(lcs, "Size", crate::length(0.0)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(line).unwrap().invalid);
        assert!(doc.object(lcs).unwrap().invalid);
    }
}
