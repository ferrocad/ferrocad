//! Link-driven `Part::*` modifier objects: `Part::Offset`, `Part::Offset2D`,
//! `Part::Thickness` and `Part::Loft`.
//!
//! Upstream these live in `FeatureOffset.cpp` (`Offset`, `Offset2D`) and
//! `PartFeatures.cpp` (`Thickness`, `Loft`). Each is a `Part::Feature` whose
//! `execute` resolves its links, calls one shape verb, and writes the result to
//! `Shape`. The wrappers follow [`crate::derived_types`]: the linked geometry is
//! already in world coordinates (a Part primitive bakes its placement), so the
//! rebuild stores world-space geometry and leaves `Placement` as the display
//! transform.
//!
//! | Type | Declared properties | Verb |
//! | --- | --- | --- |
//! | `Part::Offset` | `Source`, `Value`, `Join` | `makeOffset` |
//! | `Part::Offset2D` | `Source`, `Value`, `Mode`, `Join`, `Fill`, `Intersection`, `SelfIntersection` (hidden) | `makeOffset2D` |
//! | `Part::Thickness` | `Faces`, `Value` | `makeThickness` |
//! | `Part::Loft` | `Sections`, `Solid` | `makeLoft` |
//!
//! # Semantics worth knowing
//!
//! - `Part::Offset2D` reuses upstream's `Mode` enumeration (`Skin`, `Pipe`,
//!   `RectoVerso`, defaulting to `Pipe`), but the 2D verb reads it the way
//!   `FeatureOffset.cpp:163-168` does: `Skin` allows an open result, `Pipe`
//!   closes it, and `RectoVerso` is rejected because a 2D offset cannot make a
//!   recto-verso wall.
//! - `Part::Thickness` resolves every `Faces` sub-name against the one linked
//!   object and hands those faces to the verb as the openings. An empty list
//!   fails the way upstream's empty closing-face list does. The tolerance is not
//!   a property upstream either: it is `Precision::Confusion()` (`1e-7`).
//! - `Part::Loft` accepts a linked wire, or a linked edge which is wrapped in a
//!   wire first. The verb needs two sections.
//!
//! # Deferred upstream properties
//!
//! These are deliberately **not declared**, because the verbs have no parameter
//! for them and a property that silently does nothing is worse than a missing
//! one. Wiring each needs a new `GeometryBackend` parameter first:
//!
//! - `Part::Offset`: `Mode` (Skin/Pipe/RectoVerso), `Intersection`,
//!   `SelfIntersection`, `Fill`. The `makeOffset` verb is
//!   `BRepOffsetAPI_MakeOffset` on a face or wire with only a join kind.
//! - `Part::Thickness`: `Mode`, `Join`, `Intersection`, `SelfIntersection`. The
//!   `makeThickness` verb hard-codes skin mode, arc join and neither flag.
//! - `Part::Loft`: `Ruled`, `Closed`, `MaxDegree`, `Linearize`. The `makeLoft`
//!   verb takes only the section list and `solid`.
//!
//! `Part::Offset2D.SelfIntersection` is the one exception: upstream hides it on
//! the derived type, so it is declared hidden for document compatibility. Its
//! tooltip states that the verb has no self-intersection parameter and the value
//! is ignored.

use std::sync::Arc;

use ferrocad_core::object_registry::{self, ObjectType};
use ferrocad_core::{Document, ObjectId, Property, prop_status};
use ferrocad_geom::Shape;
use ferrocad_types::Placement;

use crate::shape_property::{ShapeProperty, make_shape_property};

/// `Part::Offset`: offset a face or wire in its plane.
pub(crate) const OFFSET_TYPE: &str = "Part::Offset";
/// `Part::Offset2D`: the 2D completion of a face or wire offset.
pub(crate) const OFFSET_2D_TYPE: &str = "Part::Offset2D";
/// `Part::Thickness`: hollow a solid, leaving selected faces open.
pub(crate) const THICKNESS_TYPE: &str = "Part::Thickness";
/// `Part::Loft`: loft through a list of section wires.
pub(crate) const LOFT_TYPE: &str = "Part::Loft";

/// Upstream's `JoinType` names, in enum order (`FeatureOffset.cpp:37`).
const JOIN_VALUES: [&str; 3] = ["Arc", "Tangent", "Intersection"];
/// Upstream's `Mode` names, in enum order (`FeatureOffset.cpp:36`).
const MODE_VALUES: [&str; 3] = ["Skin", "Pipe", "RectoVerso"];
/// Upstream's `Precision::Confusion()`, the thickness tolerance it passes.
const THICKNESS_TOLERANCE: f64 = 1e-7;

/// Register the four modifier types (called from [`crate::register`]).
pub(crate) fn register() {
    object_registry::register(OFFSET_TYPE, Arc::new(Offset));
    object_registry::register(OFFSET_2D_TYPE, Arc::new(Offset2D));
    object_registry::register(THICKNESS_TYPE, Arc::new(Thickness));
    object_registry::register(LOFT_TYPE, Arc::new(Loft));
}

fn empty_shape() -> Property {
    make_shape_property(ShapeProperty::empty())
}

/// The shared `Part::Feature` tail: `Placement` and an output `Shape`.
fn with_feature_properties(
    mut own: Vec<(String, Property, u32)>,
) -> Vec<(String, Property, u32)> {
    own.push((
        "Placement".to_string(),
        Property::Placement(Placement::identity()),
        prop_status::NONE,
    ));
    own.push(("Shape".to_string(), empty_shape(), prop_status::NONE));
    own
}

fn enumeration(values: &[&str], index: usize) -> Property {
    Property::Enumeration(values.iter().map(|value| value.to_string()).collect(), index)
}

/// The object name a `Link` property points at, when set.
fn link(doc: &Document, id: ObjectId, name: &str) -> Option<String> {
    match doc.object(id)?.properties.get(name)? {
        Property::Link(object) if !object.is_empty() => Some(object.clone()),
        _ => None,
    }
}

/// The object names of a `LinkList` property.
fn links(doc: &Document, id: ObjectId, name: &str) -> Vec<String> {
    match doc.object(id).and_then(|object| object.properties.get(name)) {
        Some(Property::LinkList(objects)) => objects.clone(),
        _ => Vec::new(),
    }
}

/// A boolean property, or `default` when absent or another kind.
fn bool_property(doc: &Document, id: ObjectId, name: &str, default: bool) -> bool {
    match doc.object(id).and_then(|object| object.properties.get(name)) {
        Some(Property::Bool(value)) => *value,
        _ => default,
    }
}

/// The selected index of an `Enumeration` property.
fn enum_index(doc: &Document, id: ObjectId, name: &str, default: usize) -> usize {
    match doc.object(id).and_then(|object| object.properties.get(name)) {
        Some(Property::Enumeration(_, index)) => *index,
        _ => default,
    }
}

/// The shape a linked object currently holds (already placed, in document space).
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

/// Store a rebuild's outcome: the shape, or an empty output plus the invalid flag.
fn store(doc: &mut Document, id: ObjectId, result: Result<Shape, String>) {
    match result {
        Ok(shape) => {
            doc.set_property_raw(
                id,
                "Shape",
                make_shape_property(ShapeProperty::new(shape)),
            );
        }
        Err(_) => {
            doc.mark_invalid(id);
            doc.set_property_raw(id, "Shape", empty_shape());
        }
    }
}

// ---------------------------------------------------------------------------
// Part::Offset
// ---------------------------------------------------------------------------

struct Offset;

impl ObjectType for Offset {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Source".to_string(),
                Property::Link(String::new()),
                prop_status::NONE,
            ),
            ("Value".to_string(), crate::length(1.0), prop_status::NONE),
            ("Join".to_string(), enumeration(&JOIN_VALUES, 0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Offset".to_string(), format!("Part offset {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let source = link(doc, id, "Source")
                .ok_or_else(|| "Offset has no Source shape linked.".to_string())?;
            let shape = linked_shape(doc, &source)?;
            let value = crate::float_property(doc, id, "Value", 1.0);
            if !value.is_finite() {
                return Err("Offset needs a finite Value".to_string());
            }
            let join = enum_index(doc, id, "Join", 0) as i32;
            crate::backend()
                .make_offset(&shape, value, join)
                .map_err(|error| format!("makeOffset failed: {error}"))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::Offset2D
// ---------------------------------------------------------------------------

struct Offset2D;

impl ObjectType for Offset2D {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Source".to_string(),
                Property::Link(String::new()),
                prop_status::NONE,
            ),
            ("Value".to_string(), crate::length(1.0), prop_status::NONE),
            // Upstream's `Offset2D` constructor switches the inherited mode to
            // `Pipe`, because the skin mode misbehaves on closed profiles.
            ("Mode".to_string(), enumeration(&MODE_VALUES, 1), prop_status::NONE),
            ("Join".to_string(), enumeration(&JOIN_VALUES, 0), prop_status::NONE),
            ("Fill".to_string(), Property::Bool(false), prop_status::NONE),
            (
                "Intersection".to_string(),
                Property::Bool(false),
                prop_status::NONE,
            ),
            // Upstream hides the inherited property on the derived type.
            (
                "SelfIntersection".to_string(),
                Property::Bool(false),
                prop_status::HIDDEN,
            ),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        if name == "SelfIntersection" {
            return Some((
                "Offset2D".to_string(),
                "Accepted for compatibility with FreeCAD documents, but the 2D \
                 offset verb has no self-intersection parameter, so the value is \
                 ignored."
                    .to_string(),
            ));
        }
        Some(("Offset2D".to_string(), format!("Part 2D offset {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let source = link(doc, id, "Source")
                .ok_or_else(|| "Offset2D has no Source shape linked.".to_string())?;
            let shape = linked_shape(doc, &source)?;
            let value = crate::float_property(doc, id, "Value", 1.0);
            if !value.is_finite() {
                return Err("Offset2D needs a finite Value".to_string());
            }
            // `FeatureOffset.cpp:163-168`: `Skin` allows an open result, `Pipe`
            // closes it, and `RectoVerso` has no 2D meaning.
            let mode = enum_index(doc, id, "Mode", 1);
            if mode == 2 {
                return Err("Mode 'Recto-Verso' is not supported for 2D offset.".to_string());
            }
            let open_result = mode == 0;
            let join = enum_index(doc, id, "Join", 0) as i32;
            let fill = bool_property(doc, id, "Fill", false);
            let intersection = bool_property(doc, id, "Intersection", false);
            // `SelfIntersection` is deliberately unread: the verb has no parameter
            // for it (see `property_meta`).
            crate::backend()
                .offset_2d(&shape, value, join, fill, open_result, intersection)
                .map_err(|error| format!("makeOffset2D failed: {error}"))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::Thickness
// ---------------------------------------------------------------------------

struct Thickness;

/// The single linked object and the face sub-names its `Faces` list selects.
fn thickness_faces(doc: &Document, id: ObjectId) -> Result<(String, Vec<String>), String> {
    let entries = match doc.object(id).and_then(|object| object.properties.get("Faces")) {
        Some(Property::LinkSubList(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    let mut base: Option<String> = None;
    let mut faces = Vec::new();
    for (object, subs) in entries {
        if object.is_empty() {
            continue;
        }
        match &base {
            None => base = Some(object.clone()),
            Some(existing) if *existing != object => {
                return Err("Thickness Faces must all belong to one object.".to_string());
            }
            Some(_) => {}
        }
        for sub in subs {
            if sub.is_empty() {
                return Err(format!(
                    "Thickness Faces entry for {object} names no face."
                ));
            }
            faces.push(sub);
        }
    }
    let base = base.ok_or_else(|| "Thickness has no Faces.".to_string())?;
    if faces.is_empty() {
        return Err("Thickness needs at least one face to leave open.".to_string());
    }
    Ok((base, faces))
}

impl ObjectType for Thickness {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Faces".to_string(),
                Property::LinkSubList(Vec::new()),
                prop_status::NONE,
            ),
            ("Value".to_string(), crate::length(1.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Thickness".to_string(), format!("Part thickness {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let (base_name, faces) = thickness_faces(doc, id)?;
            let base = linked_shape(doc, &base_name)?;
            let mut closing = Vec::with_capacity(faces.len());
            for name in faces {
                let face = crate::backend().resolve(&base, &name).ok_or_else(|| {
                    format!("Thickness face {base_name}.{name} does not resolve.")
                })?;
                closing.push(face);
            }
            let value = crate::float_property(doc, id, "Value", 1.0);
            if !value.is_finite() || value == 0.0 {
                return Err("Thickness needs a non-zero, finite Value.".to_string());
            }
            crate::backend()
                .make_thickness(&base, &closing, value, THICKNESS_TOLERANCE)
                .map_err(|error| format!("makeThickness failed: {error}"))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::Loft
// ---------------------------------------------------------------------------

struct Loft;

/// A loft section: a wire, or an edge wrapped in one.
fn section_wire(shape: &Shape) -> Result<Shape, String> {
    match crate::backend().shape_type(shape) {
        Some("Wire") => Ok(shape.clone()),
        Some("Edge") => crate::backend()
            .make_wire(std::slice::from_ref(shape))
            .map_err(|error| format!("cannot wrap the edge in a wire: {error}")),
        _ => Err("a loft section must be a wire or an edge".to_string()),
    }
}

impl ObjectType for Loft {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Sections".to_string(),
                Property::LinkList(Vec::new()),
                prop_status::NONE,
            ),
            // Upstream's constructor default; the verb's own argument defaults to
            // false, so the property is what decides.
            ("Solid".to_string(), Property::Bool(true), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Loft".to_string(), format!("Part loft {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let names = links(doc, id, "Sections");
            if names.is_empty() {
                return Err("Loft has no Sections.".to_string());
            }
            let mut wires = Vec::with_capacity(names.len());
            for name in &names {
                let shape = linked_shape(doc, name)?;
                wires.push(
                    section_wire(&shape).map_err(|reason| format!("section {name}: {reason}"))?,
                );
            }
            if wires.len() < 2 {
                return Err("a loft needs at least two sections.".to_string());
            }
            let solid = bool_property(doc, id, "Solid", true);
            crate::backend()
                .make_loft(&wires, solid)
                .map_err(|error| format!("makeLoft failed: {error}"))
        })();
        store(doc, id, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::{Document, Quantity, Unit};
    use ferrocad_geom::ElementKind;
    use ferrocad_occt::OcctBackend;

    fn setup() {
        crate::register(Arc::new(OcctBackend::new()));
    }

    fn stored_shape(doc: &Document, id: ObjectId) -> Shape {
        crate::shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
            .unwrap()
            .shape()
            .expect("the modifier produced a shape")
    }

    fn box_object(doc: &mut Document, name: &str, size: f64) -> ObjectId {
        let id = doc.add_object(name, crate::BOX_TYPE);
        doc.set_property(id, "Length", Property::Float(size))
            .unwrap();
        doc.set_property(id, "Width", Property::Float(size))
            .unwrap();
        doc.set_property(id, "Height", Property::Float(size))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        id
    }

    /// A 10 x 10 `Part::Plane` face at the origin.
    fn plane_object(doc: &mut Document, name: &str) -> ObjectId {
        let id = doc.add_object(name, crate::simple_primitives::PLANE_TYPE);
        doc.set_property(id, "Length", Property::Float(10.0))
            .unwrap();
        doc.set_property(id, "Width", Property::Float(10.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        id
    }

    fn circle_object(doc: &mut Document, name: &str, radius: f64, z: f64) -> ObjectId {
        let id = doc.add_object(name, crate::simple_primitives::CIRCLE_TYPE);
        doc.set_property(id, "Radius", Property::Float(radius))
            .unwrap();
        doc.set_property(
            id,
            "Placement",
            Property::Placement(Placement::new(
                ferrocad_types::Vector3::new(0.0, 0.0, z),
                ferrocad_types::Rotation::identity(),
            )),
        )
        .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        id
    }

    #[test]
    fn the_four_modifier_types_are_registered() {
        setup();
        for type_id in [OFFSET_TYPE, OFFSET_2D_TYPE, THICKNESS_TYPE, LOFT_TYPE] {
            assert!(
                object_registry::is_registered(type_id),
                "{type_id} is not registered"
            );
        }
    }

    #[test]
    fn the_modifier_types_declare_the_properties_their_verbs_support() {
        setup();
        let mut doc = Document::new();

        let offset = doc.add_object("DeclarationOffset", OFFSET_TYPE);
        let object = doc.object(offset).unwrap();
        assert_eq!(
            object.properties.get("Source"),
            Some(&Property::Link(String::new()))
        );
        assert!(matches!(
            object.properties.get("Value"),
            Some(Property::Quantity(quantity)) if (quantity.value_mm() - 1.0).abs() < 1e-9
        ));
        assert_eq!(
            object.properties.get("Value").unwrap().type_name(),
            "App::PropertyLength"
        );
        assert_eq!(
            object.properties.get("Join"),
            Some(&enumeration(&JOIN_VALUES, 0))
        );
        for deferred in ["Mode", "Intersection", "SelfIntersection", "Fill"] {
            assert!(
                object.properties.get(deferred).is_none(),
                "Offset must not declare the unsupported {deferred}"
            );
        }

        let offset_2d = doc.add_object("DeclarationOffset2D", OFFSET_2D_TYPE);
        let object = doc.object(offset_2d).unwrap();
        assert_eq!(
            object.properties.get("Mode"),
            Some(&enumeration(&MODE_VALUES, 1))
        );
        assert_eq!(
            object.properties.get("Fill"),
            Some(&Property::Bool(false))
        );
        assert_eq!(
            object.properties.get("Intersection"),
            Some(&Property::Bool(false))
        );
        assert_eq!(
            object.properties.get("SelfIntersection"),
            Some(&Property::Bool(false))
        );
        assert!(
            object
                .properties
                .status("SelfIntersection")
                .is_some_and(|status| status & prop_status::HIDDEN != 0),
            "upstream hides SelfIntersection on Offset2D"
        );

        let thickness = doc.add_object("DeclarationThickness", THICKNESS_TYPE);
        let object = doc.object(thickness).unwrap();
        assert_eq!(
            object.properties.get("Faces"),
            Some(&Property::LinkSubList(Vec::new()))
        );
        assert_eq!(
            object.properties.get("Faces").unwrap().type_name(),
            "App::PropertyLinkSubList"
        );
        assert!(matches!(
            object.properties.get("Value"),
            Some(Property::Quantity(quantity)) if (quantity.value_mm() - 1.0).abs() < 1e-9
        ));
        for deferred in ["Mode", "Join", "Intersection", "SelfIntersection"] {
            assert!(
                object.properties.get(deferred).is_none(),
                "Thickness must not declare the unsupported {deferred}"
            );
        }

        let loft = doc.add_object("DeclarationLoft", LOFT_TYPE);
        let object = doc.object(loft).unwrap();
        assert_eq!(
            object.properties.get("Sections"),
            Some(&Property::LinkList(Vec::new()))
        );
        assert_eq!(object.properties.get("Solid"), Some(&Property::Bool(true)));
        for deferred in ["Ruled", "Closed", "MaxDegree", "Linearize"] {
            assert!(
                object.properties.get(deferred).is_none(),
                "Loft must not declare the unsupported {deferred}"
            );
        }
    }

    #[test]
    fn an_offset_grows_a_face_in_its_plane() {
        setup();
        let mut doc = Document::new();
        plane_object(&mut doc, "OffsetPlane");
        let id = doc.add_object("Offset", OFFSET_TYPE);
        doc.set_property(id, "Source", Property::Link("OffsetPlane".to_string()))
            .unwrap();
        doc.set_property(
            id,
            "Value",
            Property::Quantity(Quantity::new(2.0, Unit::Millimeter)),
        )
        .unwrap();
        // Mitered corners keep the expected area exact.
        doc.set_property(id, "Join", enumeration(&JOIN_VALUES, 2))
            .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        let mass = crate::backend().mass_properties(&shape).expect("an offset face");
        assert!((mass.area - 196.0).abs() < 1e-6, "area {}", mass.area);
    }

    #[test]
    fn a_two_dimensional_offset_grows_a_face_in_its_plane() {
        setup();
        let mut doc = Document::new();
        plane_object(&mut doc, "Offset2DPlane");
        let id = doc.add_object("Offset2D", OFFSET_2D_TYPE);
        doc.set_property(id, "Source", Property::Link("Offset2DPlane".to_string()))
            .unwrap();
        doc.set_property(
            id,
            "Value",
            Property::Quantity(Quantity::new(2.0, Unit::Millimeter)),
        )
        .unwrap();
        doc.set_property(id, "Join", enumeration(&JOIN_VALUES, 2))
            .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        let mass = crate::backend().mass_properties(&shape).expect("an offset face");
        assert!((mass.area - 196.0).abs() < 1e-6, "area {}", mass.area);
    }

    #[test]
    fn a_recto_verso_two_dimensional_offset_is_invalid() {
        setup();
        let mut doc = Document::new();
        plane_object(&mut doc, "RectoVersoPlane");
        let id = doc.add_object("RectoVerso", OFFSET_2D_TYPE);
        doc.set_property(id, "Source", Property::Link("RectoVersoPlane".to_string()))
            .unwrap();
        doc.set_property(id, "Mode", enumeration(&MODE_VALUES, 2))
            .unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_thickness_hollows_a_box_and_leaves_a_face_open() {
        setup();
        let mut doc = Document::new();
        box_object(&mut doc, "ThicknessBox", 10.0);
        let id = doc.add_object("Thickness", THICKNESS_TYPE);
        doc.set_property(
            id,
            "Faces",
            Property::LinkSubList(vec![("ThicknessBox".to_string(), vec!["Face1".to_string()])]),
        )
        .unwrap();
        doc.set_property(
            id,
            "Value",
            Property::Quantity(Quantity::new(1.0, Unit::Millimeter)),
        )
        .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        let mass = crate::backend().mass_properties(&shape).expect("a hollowed solid");
        assert!(mass.volume > 0.0, "volume {}", mass.volume);
        assert!(mass.volume < 1000.0, "the wall is thinner than the box");
        assert!(
            crate::backend().elements(&shape, ElementKind::Face).len() > 6,
            "hollowing adds the inner walls"
        );
    }

    #[test]
    fn a_loft_builds_a_solid_through_two_sections() {
        setup();
        let mut doc = Document::new();
        circle_object(&mut doc, "LoftBottom", 5.0, 0.0);
        circle_object(&mut doc, "LoftTop", 5.0, 10.0);
        let id = doc.add_object("Loft", LOFT_TYPE);
        doc.set_property(
            id,
            "Sections",
            Property::LinkList(vec!["LoftBottom".to_string(), "LoftTop".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(crate::backend().shape_type(&shape), Some("Solid"));
        let mass = crate::backend().mass_properties(&shape).expect("a lofted solid");
        let cylinder = std::f64::consts::PI * 25.0 * 10.0;
        assert!(
            (mass.volume - cylinder).abs() < 1.0,
            "volume {} vs {cylinder}",
            mass.volume
        );
    }

    #[test]
    fn the_modifier_types_without_their_sources_are_invalid() {
        setup();
        let mut doc = Document::new();
        plane_object(&mut doc, "ValidForMissingSources");
        box_object(&mut doc, "ThicknessBase", 10.0);

        let unsourced = doc.add_object("UnsourcedOffset", OFFSET_TYPE);
        doc.set_property(unsourced, "Value", crate::length(2.0))
            .unwrap();
        let missing = doc.add_object("MissingOffsetSource", OFFSET_TYPE);
        doc.set_property(missing, "Source", Property::Link("NoSuchObject".to_string()))
            .unwrap();

        let no_faces = doc.add_object("ThicknessWithoutFaces", THICKNESS_TYPE);
        doc.set_property(no_faces, "Value", crate::length(1.0))
            .unwrap();
        let unknown_face = doc.add_object("ThicknessUnknownFace", THICKNESS_TYPE);
        doc.set_property(
            unknown_face,
            "Faces",
            Property::LinkSubList(vec![(
                "ThicknessBase".to_string(),
                vec!["Face99".to_string()],
            )]),
        )
        .unwrap();

        let no_sections = doc.add_object("LoftWithoutSections", LOFT_TYPE);
        doc.set_property(no_sections, "Solid", Property::Bool(true))
            .unwrap();
        let one_section = doc.add_object("LoftWithOneSection", LOFT_TYPE);
        doc.set_property(
            one_section,
            "Sections",
            Property::LinkList(vec!["ValidForMissingSources".to_string()]),
        )
        .unwrap();

        let _ = doc.recompute();
        for id in [
            unsourced,
            missing,
            no_faces,
            unknown_face,
            no_sections,
            one_section,
        ] {
            assert!(
                doc.object(id).unwrap().invalid,
                "{} should be invalid without a usable source",
                doc.object(id).unwrap().name
            );
        }
    }
}
