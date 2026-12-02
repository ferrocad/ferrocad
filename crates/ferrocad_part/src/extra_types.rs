//! `Part::Ellipsoid` and `Part::Face`.
//!
//! Both are upstream `Part` features that do not fit the simple-primitive shape:
//! the ellipsoid is a sphere pushed through a non-uniform general transform, and a
//! face is built from a list of linked source shapes. They are kept in a separate
//! module so the primitive and derived-type lists stay focused.
//!
//! # `Part::Ellipsoid`
//!
//! Upstream (`PrimitiveFeature.cpp`) builds a sphere of `Radius2` and applies a
//! `gp_GTrsf` with scales `X = 1`, `Y = Radius3 / Radius2`, `Z = Radius1 / Radius2`.
//! `Radius3 = 0` (the default) means "the same as `Radius2`", kept for documents
//! saved before the third radius existed. So the default 2/4/0 ellipsoid has
//! semi-axes 4, 4, 2.
//!
//! The angular slice (`Angle1`/`Angle2`/`Angle3`) has no seam call: the backend's
//! `make_sphere` builds a complete sphere. The properties are still declared with
//! upstream's defaults so a saved document round-trips, but a non-default angle is
//! **rejected** (the object is marked invalid) rather than silently ignored.
//!
//! # `Part::Face`
//!
//! `Sources` is the `App::PropertyLinkList` of objects whose shapes are fed to a
//! face maker. Compounds are flattened recursively so a `Part::Compound` of wires
//! works as a source; vertices are dropped, as upstream's `FaceMaker::addShape`
//! does. An empty source list (or one that flattens to nothing) is invalid.
//!
//! The face maker is selected by `FaceMakerClass`, mirroring `Part.makeFace`:
//!
//! | `FaceMakerClass` | Seam call |
//! | --- | --- |
//! | `Part::FaceMakerCheese` (default), `Unified`, `Bullseye`, `Ring`, `BuildFace` | `make_faces` |
//! | `Part::FaceMakerSimple` | one `make_face` per wire, compounded |
//! | `Part::FaceMakerExtrusion`, or any other unknown name | `make_face` |
//!
//! Upstream's new-object default is `Part::FaceMakerUnified` (`setupObject`), while
//! the constructor/legacy default is `Part::FaceMakerCheese`; this crate follows
//! its other document types and uses the constructor default. `Bullseye` is
//! approximated by `make_faces`, which implements the same even-odd nest/hole rule
//! without the OCCT-only bull's-eye builder. `Simple` is the one maker with no
//! direct seam equivalent, so it is built wire by wire.

use std::sync::Arc;

use ferrocad_core::object_registry::{self, ObjectType};
use ferrocad_core::{Document, ObjectId, Property, Quantity, Unit, prop_status};
use ferrocad_geom::Shape;
use ferrocad_types::{Matrix4, Placement, Vector3};

use crate::{ShapeProperty, backend, float_property, length, make_shape_property};

/// `Part::Ellipsoid`: a sphere with three different semi-axes.
pub(crate) const ELLIPSOID_TYPE: &str = "Part::Ellipsoid";
/// `Part::Face`: faces built from a list of linked source shapes.
pub(crate) const FACE_TYPE: &str = "Part::Face";

/// OCCT's `Precision::Confusion`, in millimetres.
const CONFUSION: f64 = 1e-7;

/// The angular tolerance for deciding whether an angle is upstream's default.
const ANGLE_TOLERANCE: f64 = 1e-9;

/// Register the two types (called from [`crate::register`]).
pub(crate) fn register() {
    object_registry::register(ELLIPSOID_TYPE, Arc::new(Ellipsoid));
    object_registry::register(FACE_TYPE, Arc::new(Face));
}

/// A degree quantity, as an `App::PropertyAngle` stores it.
fn angle(value: f64) -> Property {
    let degree = Unit::parse("deg").expect("'deg' is a known unit");
    Property::Quantity(Quantity::new(value, degree))
}

/// Read an angle property in degrees (accepting a bare float, as the primitives do).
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

/// Store a rebuild's outcome: the placed shape, or an empty output plus invalid.
fn store(doc: &mut Document, id: ObjectId, result: Result<Shape, String>) {
    match result {
        Ok(shape) => {
            let shape = match placement_property(doc, id) {
                Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
                None => shape,
            };
            doc.set_property_raw(
                id,
                "Shape",
                make_shape_property(ShapeProperty::new(shape)),
            );
        }
        Err(_) => {
            doc.mark_invalid(id);
            doc.set_property_raw(
                id,
                "Shape",
                make_shape_property(ShapeProperty::empty()),
            );
        }
    }
}

/// The shared `Part::Feature` tail: `Placement` and an empty output `Shape`.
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

/// A diagonal `(x, y, z)` matrix about the origin, as `general_transform` takes it.
fn diagonal_matrix(x: f64, y: f64, z: f64) -> Matrix4 {
    let mut values = Matrix4::identity().m;
    values[0] = x;
    values[5] = y;
    values[10] = z;
    Matrix4::from_values(values)
}

// ---------------------------------------------------------------------------
// Part::Ellipsoid
// ---------------------------------------------------------------------------

struct Ellipsoid;

impl ObjectType for Ellipsoid {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            ("Radius1".to_string(), length(2.0), prop_status::NONE),
            ("Radius2".to_string(), length(4.0), prop_status::NONE),
            ("Radius3".to_string(), length(0.0), prop_status::NONE),
            ("Angle1".to_string(), angle(-90.0), prop_status::NONE),
            ("Angle2".to_string(), angle(90.0), prop_status::NONE),
            ("Angle3".to_string(), angle(360.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Ellipsoid".to_string(), format!("Part ellipsoid {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let radius1 = float_property(doc, id, "Radius1", 2.0);
            let radius2 = float_property(doc, id, "Radius2", 4.0);
            let radius3 = float_property(doc, id, "Radius3", 0.0);
            let angle1 = degrees_property(doc, id, "Angle1", -90.0);
            let angle2 = degrees_property(doc, id, "Angle2", 90.0);
            let angle3 = degrees_property(doc, id, "Angle3", 360.0);

            if radius1 < CONFUSION || radius2 < CONFUSION {
                return Err("radius of ellipsoid too small".to_string());
            }
            // The seam's sphere has no angular slice. Refuse a non-default slice
            // instead of declaring properties that would do nothing.
            if (angle1 + 90.0).abs() > ANGLE_TOLERANCE
                || (angle2 - 90.0).abs() > ANGLE_TOLERANCE
                || (angle3 - 360.0).abs() > ANGLE_TOLERANCE
            {
                return Err("the ellipsoid angular slice is not supported".to_string());
            }

            // Upstream: `Radius3 == 0` means "same as Radius2".
            let radius3 = if radius3 >= CONFUSION { radius3 } else { radius2 };
            let scale_y = radius3 / radius2;
            let scale_z = radius1 / radius2;

            let sphere = backend()
                .make_sphere(radius2, Vector3::zero())
                .map_err(|error| format!("cannot build the ellipsoid's sphere: {error}"))?;
            backend()
                .general_transform(&sphere, &diagonal_matrix(1.0, scale_y, scale_z))
                .map_err(|error| format!("cannot scale the ellipsoid: {error}"))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::Face
// ---------------------------------------------------------------------------

struct Face;

/// The object names of a `LinkList` property.
fn links(doc: &Document, id: ObjectId, name: &str) -> Vec<String> {
    match doc.object(id).and_then(|object| object.properties.get(name)) {
        Some(Property::LinkList(objects)) => objects.clone(),
        _ => Vec::new(),
    }
}

/// The shape a linked object currently holds.
fn linked_shape(doc: &Document, name: &str) -> Result<Shape, String> {
    let id = doc
        .get_by_name(name)
        .ok_or_else(|| format!("no object named {name}"))?;
    doc.object(id)
        .and_then(|object| object.properties.get("Shape"))
        .and_then(crate::shape_of)
        .and_then(|property| property.shape())
        .ok_or_else(|| format!("object {name} has no shape"))
}

/// The selected face-maker class, or upstream's default when the property is absent.
fn face_maker(doc: &Document, id: ObjectId) -> String {
    match doc
        .object(id)
        .and_then(|object| object.properties.get("FaceMakerClass"))
    {
        Some(Property::String(value)) => value.clone(),
        _ => "Part::FaceMakerCheese".to_string(),
    }
}

/// Append `shape`'s flattened children to `out`.
///
/// A compound is expanded recursively because `Part::Compound` is the usual way a
/// set of sketch wires reaches a `Part::Face`. Vertices are dropped (upstream's
/// `FaceMaker::addShape` ignores them); a compound that holds none is taken whole
/// so a backend without `children` cannot silently produce an empty source list.
fn flatten_into(shape: Shape, out: &mut Vec<Shape>) {
    let kernel = backend();
    match kernel.shape_type(&shape) {
        Some("Compound") => {
            let children = kernel.children(&shape);
            if children.is_empty() {
                out.push(shape);
                return;
            }
            for child in children {
                flatten_into(child, out);
            }
        }
        Some("Vertex") => {}
        _ => out.push(shape),
    }
}

/// Build a face (or faces) from the flattened source shapes.
fn build_faces(shapes: &[Shape], maker: &str) -> Result<Shape, String> {
    let kernel = backend();
    match maker {
        // One face per wire, with no hole/nesting analysis.
        "Part::FaceMakerSimple" => {
            let mut faces = Vec::with_capacity(shapes.len());
            for shape in shapes {
                faces.push(
                    kernel
                        .make_face(std::slice::from_ref(shape))
                        .map_err(|error| format!("makeFace failed: {error}"))?,
                );
            }
            match faces.len() {
                0 => Err("no shapes linked".to_string()),
                1 => Ok(faces.remove(0)),
                _ => kernel
                    .make_compound(&faces)
                    .map_err(|error| format!("makeFace failed: {error}")),
            }
        }
        // Even-odd nesting (holes and islands).
        "Part::FaceMakerCheese"
        | "Part::FaceMakerUnified"
        | "Part::FaceMakerBullseye"
        | "Part::FaceMakerRing"
        | "Part::FaceMakerBuildFace" => kernel
            .make_faces(shapes)
            .map_err(|error| format!("makeFace failed: {error}")),
        // First wire is the boundary and the rest are holes; upstream's
        // FaceMakerExtrusion does not support islands.
        "Part::FaceMakerExtrusion" => kernel
            .make_face(shapes)
            .map_err(|error| format!("makeFace failed: {error}")),
        other => Err(format!("unknown face maker {other}")),
    }
}

impl ObjectType for Face {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Sources".to_string(),
                Property::LinkList(Vec::new()),
                prop_status::NONE,
            ),
            (
                "FaceMakerClass".to_string(),
                Property::String("Part::FaceMakerCheese".to_string()),
                prop_status::NONE,
            ),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Face".to_string(), format!("Part face {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let names = links(doc, id, "Sources");
            if names.is_empty() {
                return Err("no shapes linked".to_string());
            }
            let mut shapes = Vec::new();
            for name in &names {
                flatten_into(linked_shape(doc, name)?, &mut shapes);
            }
            if shapes.is_empty() {
                return Err("no shapes linked".to_string());
            }
            build_faces(&shapes, &face_maker(doc, id))
        })();
        store(doc, id, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::COMPOUND_TYPE;
    use crate::simple_primitives::POLYGON_TYPE;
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
            .expect("the feature produced a shape")
    }

    fn mass(shape: &Shape) -> ferrocad_geom::MassProperties {
        backend().mass_properties(shape).expect("mass properties")
    }

    /// A closed square wire at `(x, y)`, as a `Part::Polygon` object.
    fn square(doc: &mut Document, name: &str, x: f64, y: f64) -> ObjectId {
        let id = doc.add_object(name, POLYGON_TYPE);
        doc.set_property(
            id,
            "Nodes",
            Property::VectorList(vec![
                Vector3::new(x, y, 0.0),
                Vector3::new(x + 1.0, y, 0.0),
                Vector3::new(x + 1.0, y + 1.0, 0.0),
                Vector3::new(x, y + 1.0, 0.0),
            ]),
        )
        .unwrap();
        doc.set_property(id, "Close", Property::Bool(true)).unwrap();
        id
    }

    #[test]
    fn registers_the_ellipsoid_and_face_types() {
        setup();
        for type_id in [ELLIPSOID_TYPE, FACE_TYPE] {
            assert!(
                object_registry::is_registered(type_id),
                "{type_id} is not registered"
            );
        }
    }

    #[test]
    fn the_ellipsoid_declares_upstream_radii_and_angles() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("DeclarationEllipsoid", ELLIPSOID_TYPE);
        let object = doc.object(id).unwrap();
        assert_eq!(object.properties.get("Radius1"), Some(&length(2.0)));
        assert_eq!(object.properties.get("Radius2"), Some(&length(4.0)));
        assert_eq!(object.properties.get("Radius3"), Some(&length(0.0)));
        assert_eq!(object.properties.get("Angle1"), Some(&angle(-90.0)));
        assert_eq!(object.properties.get("Angle2"), Some(&angle(90.0)));
        assert_eq!(object.properties.get("Angle3"), Some(&angle(360.0)));
    }

    #[test]
    fn a_part_ellipsoid_scales_a_sphere_along_each_axis() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Ellipsoid", ELLIPSOID_TYPE);
        // Touch a radius so the fresh object executes on this recompute.
        doc.set_property(id, "Radius3", length(6.0)).unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().shape_type(&shape), Some("Solid"));
        // Semi-axes are (Radius2, Radius3, Radius1) = (4, 6, 2).
        let expected = 4.0 / 3.0 * std::f64::consts::PI * 4.0 * 6.0 * 2.0;
        let volume = mass(&shape).volume;
        assert!(
            (volume - expected).abs() <= 1e-3 * expected,
            "expected about {expected}, got {volume}"
        );
    }

    #[test]
    fn a_zero_third_radius_means_the_second_radius() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("DefaultEllipsoid", ELLIPSOID_TYPE);
        doc.set_property(id, "Placement", Property::Placement(Placement::identity()))
            .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        // Default 2/4/0 gives semi-axes (4, 4, 2).
        let expected = 4.0 / 3.0 * std::f64::consts::PI * 4.0 * 4.0 * 2.0;
        let volume = mass(&shape).volume;
        assert!(
            (volume - expected).abs() <= 1e-3 * expected,
            "expected about {expected}, got {volume}"
        );
    }

    #[test]
    fn a_zero_ellipsoid_radius_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("BadEllipsoid", ELLIPSOID_TYPE);
        doc.set_property(id, "Radius1", length(0.0)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn an_ellipsoid_angular_slice_is_rejected() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("SlicedEllipsoid", ELLIPSOID_TYPE);
        doc.set_property(id, "Angle3", angle(180.0)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn the_face_declares_an_empty_source_list_and_a_maker() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("DeclarationFace", FACE_TYPE);
        let object = doc.object(id).unwrap();
        assert_eq!(
            object.properties.get("Sources"),
            Some(&Property::LinkList(Vec::new()))
        );
        assert_eq!(
            object.properties.get("FaceMakerClass"),
            Some(&Property::String("Part::FaceMakerCheese".to_string()))
        );
    }

    #[test]
    fn a_part_face_executes_from_linked_wire_sources() {
        setup();
        let mut doc = Document::new();
        square(&mut doc, "SquareA", 0.0, 0.0);
        square(&mut doc, "SquareB", 2.0, 0.0);
        doc.recompute().unwrap();

        let id = doc.add_object("Face", FACE_TYPE);
        doc.set_property(
            id,
            "Sources",
            Property::LinkList(vec!["SquareA".to_string(), "SquareB".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().elements(&shape, ElementKind::Face).len(), 2);
        assert!((mass(&shape).area - 2.0).abs() < 1e-6);
    }

    #[test]
    fn a_part_face_flattens_a_linked_compound() {
        setup();
        let mut doc = Document::new();
        square(&mut doc, "SquareA", 0.0, 0.0);
        square(&mut doc, "SquareB", 2.0, 0.0);
        let compound = doc.add_object("Compound", COMPOUND_TYPE);
        doc.set_property(
            compound,
            "Links",
            Property::LinkList(vec!["SquareA".to_string(), "SquareB".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(compound).unwrap().invalid);

        let id = doc.add_object("FaceFromCompound", FACE_TYPE);
        doc.set_property(
            id,
            "Sources",
            Property::LinkList(vec!["Compound".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().elements(&shape, ElementKind::Face).len(), 2);
    }

    #[test]
    fn a_part_face_without_sources_is_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("EmptyFace", FACE_TYPE);
        // Touch the property so the fresh object actually executes.
        doc.set_property(id, "Sources", Property::LinkList(Vec::new()))
            .unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_part_face_with_an_unknown_maker_is_invalid() {
        setup();
        let mut doc = Document::new();
        square(&mut doc, "SquareA", 0.0, 0.0);
        doc.recompute().unwrap();

        let id = doc.add_object("BogusFace", FACE_TYPE);
        doc.set_property(
            id,
            "Sources",
            Property::LinkList(vec!["SquareA".to_string()]),
        )
        .unwrap();
        doc.set_property(
            id,
            "FaceMakerClass",
            Property::String("Part::FaceMakerBogus".to_string()),
        )
        .unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }
}
