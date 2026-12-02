//! Derived `Part::*` object types: thin document wrappers over shape verbs.
//!
//! Upstream keeps these in `PartFeatures.cpp`, `FeatureScale.cpp`,
//! `FeaturePartSection.cpp` and `FeatureCompound.cpp`. Each is a `Part::Feature`
//! (or `Part::Boolean`/`Part::Compound`) whose `execute` reads one or two linked
//! shapes, calls the kernel, and writes the result to its output `Shape`.
//!
//! - **`Part::Refine`** — `Source` plus `Refine`; runs the backend's unifier.
//! - **`Part::Reverse`** — `Source`; reverses orientation and mirrors the source's
//!   transform into `Placement` (upstream `PartFeatures.cpp:501-503`).
//! - **`Part::Scale`** — `Base`; a uniform factor or a diagonal non-uniform matrix.
//! - **`Part::Section`** — `Base`/`Tool`; the edges where the two shapes meet, with
//!   `Refine` folded in.
//! - **`Part::Compound2`** — a `Part::Compound` alias (upstream keeps `Shape`
//!   transient and rebuilds it on restore; [`ObjectType`] has no restore hook, so
//!   the ordinary compound `execute` is the honest equivalent).
//!
//! # Approximations
//!
//! `Part::Section` carries upstream's `Approximation` boolean so a saved document
//! round-trips, but the geometry seam's `section` has no approximation parameter:
//! the property is **accepted and ignored**, and its tooltip says so. `Refine` is a
//! no-op when the backend has no unifier (the unrefined shape is kept), matching the
//! `refine` verb.
//!
//! The derived shapes are built from the source's **stored** geometry, which in
//! FerroCAD already includes the source's placement. The result is stored as
//! world-space geometry with an identity `ShapeProperty` placement, exactly as
//! [`crate::simple_primitives`] stores its results.

use std::sync::Arc;

use ferrocad_core::object_registry::{self, ObjectType};
use ferrocad_core::{Document, ObjectId, Property, prop_status};
use ferrocad_geom::Shape;
use ferrocad_types::{Matrix4, Placement, Vector3};

use crate::containers;
use crate::geometry::scale_matrix;
use crate::{ShapeProperty, backend, float_property, make_shape_property, shape_of};

/// `Part::Refine`: unify a source shape's coincident faces/edges.
pub(crate) const REFINE_TYPE: &str = "Part::Refine";
/// `Part::Reverse`: the source geometry with reversed orientation.
pub(crate) const REVERSE_TYPE: &str = "Part::Reverse";
/// `Part::Scale`: uniform or per-axis scaling of a base shape.
pub(crate) const SCALE_TYPE: &str = "Part::Scale";
/// `Part::Section`: the intersection edges of a base and a tool.
pub(crate) const SECTION_TYPE: &str = "Part::Section";
/// `Part::Compound2`: a compound rebuilt on every recompute.
pub(crate) const COMPOUND2_TYPE: &str = "Part::Compound2";

/// Register the five derived types (called from [`crate::register`]).
pub(crate) fn register() {
    object_registry::register(REFINE_TYPE, Arc::new(Refine));
    object_registry::register(REVERSE_TYPE, Arc::new(Reverse));
    object_registry::register(SCALE_TYPE, Arc::new(Scale));
    object_registry::register(SECTION_TYPE, Arc::new(Section));
    // Upstream's `Part::Compound2` only marks `Shape` transient and rebuilds it in
    // `onDocumentRestored`; without a restore hook the ordinary compound is the
    // same object with a persisted output, so reuse it verbatim.
    object_registry::register(COMPOUND2_TYPE, Arc::new(containers::Compound));
}

/// An empty `Shape` output.
fn empty_shape() -> Property {
    make_shape_property(ShapeProperty::empty())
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
    own.push(("Shape".to_string(), empty_shape(), prop_status::NONE));
    own
}

/// The object name a `Link` property points at, when set.
fn link(doc: &Document, id: ObjectId, name: &str) -> Option<String> {
    match doc.object(id)?.properties.get(name)? {
        Property::Link(object) if !object.is_empty() => Some(object.clone()),
        _ => None,
    }
}

/// A boolean property, or `default` when absent or another kind.
fn bool_property(doc: &Document, id: ObjectId, name: &str, default: bool) -> bool {
    match doc.object(id).and_then(|object| object.properties.get(name)) {
        Some(Property::Bool(value)) => *value,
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
        .and_then(shape_of)
        .and_then(|property| property.shape())
        .ok_or_else(|| format!("object {name} has no shape"))
}

/// The `Placement` property of a linked object, or the identity.
fn linked_placement(doc: &Document, name: &str) -> Placement {
    doc.get_by_name(name)
        .and_then(|id| doc.object(id))
        .and_then(|object| match object.properties.get("Placement") {
            Some(Property::Placement(placement)) => Some(*placement),
            _ => None,
        })
        .unwrap_or_else(Placement::identity)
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
// Part::Refine
// ---------------------------------------------------------------------------

struct Refine;

impl ObjectType for Refine {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Source".to_string(),
                Property::Link(String::new()),
                prop_status::NONE,
            ),
            ("Refine".to_string(), Property::Bool(true), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Refine".to_string(), format!("Part refine {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let source = link(doc, id, "Source").ok_or_else(|| "Refine has no Source".to_string())?;
            let shape = linked_shape(doc, &source)?;
            if !bool_property(doc, id, "Refine", true) {
                return Ok(shape);
            }
            Ok(backend()
                .refine(&shape)
                .map(|result| result.shape)
                .unwrap_or(shape))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::Reverse
// ---------------------------------------------------------------------------

struct Reverse;

impl ObjectType for Reverse {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![(
            "Source".to_string(),
            Property::Link(String::new()),
            prop_status::NONE,
        )])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Reverse".to_string(), format!("Part reverse {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<(Shape, Placement), String> {
            let source = link(doc, id, "Source").ok_or_else(|| "Reverse has no Source".to_string())?;
            let shape = linked_shape(doc, &source)?;
            let reversed = backend()
                .reversed(&shape)
                .map_err(|error| format!("reverse failed: {error}"))?;
            // Upstream copies the source's accumulated transform into `Placement`
            // (`PartFeatures.cpp:501-503`), so a move of the source is inherited.
            Ok((reversed, linked_placement(doc, &source)))
        })();
        match result {
            Ok((shape, placement)) => {
                doc.set_property_raw(id, "Placement", Property::Placement(placement));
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
}

// ---------------------------------------------------------------------------
// Part::Scale
// ---------------------------------------------------------------------------

struct Scale;

/// A diagonal `(x, y, z)` scale about the origin, as `general_transform` takes it.
fn diagonal_scale_matrix(x: f64, y: f64, z: f64) -> Matrix4 {
    let mut values = Matrix4::identity().m;
    values[0] = x;
    values[5] = y;
    values[10] = z;
    Matrix4::from_values(values)
}

impl ObjectType for Scale {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Base".to_string(),
                Property::Link(String::new()),
                prop_status::NONE,
            ),
            ("Uniform".to_string(), Property::Bool(true), prop_status::NONE),
            (
                "UniformScale".to_string(),
                Property::Float(1.0),
                prop_status::NONE,
            ),
            ("XScale".to_string(), Property::Float(1.0), prop_status::NONE),
            ("YScale".to_string(), Property::Float(1.0), prop_status::NONE),
            ("ZScale".to_string(), Property::Float(1.0), prop_status::NONE),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Scale".to_string(), format!("Part scale {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let base = link(doc, id, "Base").ok_or_else(|| "Scale has no Base".to_string())?;
            let shape = linked_shape(doc, &base)?;
            let kernel = backend();
            if bool_property(doc, id, "Uniform", true) {
                let factor = float_property(doc, id, "UniformScale", 1.0);
                if !(factor > 0.0) || !factor.is_finite() {
                    return Err("Scale needs a positive uniform factor".to_string());
                }
                kernel
                    .transform_geometry(&shape, &scale_matrix(factor, Vector3::zero()), true)
                    .map_err(|error| format!("scale failed: {error}"))
            } else {
                let x = float_property(doc, id, "XScale", 1.0);
                let y = float_property(doc, id, "YScale", 1.0);
                let z = float_property(doc, id, "ZScale", 1.0);
                if [x, y, z].iter().any(|factor| !factor.is_finite() || *factor == 0.0) {
                    return Err("Scale needs finite, non-zero per-axis factors".to_string());
                }
                kernel
                    .general_transform(&shape, &diagonal_scale_matrix(x, y, z))
                    .map_err(|error| format!("scale failed: {error}"))
            }
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::Section
// ---------------------------------------------------------------------------

struct Section;

impl ObjectType for Section {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![
            (
                "Base".to_string(),
                Property::Link(String::new()),
                prop_status::NONE,
            ),
            (
                "Tool".to_string(),
                Property::Link(String::new()),
                prop_status::NONE,
            ),
            ("Refine".to_string(), Property::Bool(true), prop_status::NONE),
            (
                "Approximation".to_string(),
                Property::Bool(false),
                prop_status::NONE,
            ),
        ])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        if name == "Approximation" {
            return Some((
                "Section".to_string(),
                "Approximate the output edges. Accepted for compatibility with \
                 FreeCAD documents, but this kernel's section has no approximation \
                 parameter, so the value is ignored."
                    .to_string(),
            ));
        }
        Some(("Section".to_string(), format!("Part section {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let base = link(doc, id, "Base").ok_or_else(|| "Section has no Base".to_string())?;
            let tool = link(doc, id, "Tool").ok_or_else(|| "Section has no Tool".to_string())?;
            let base_shape = linked_shape(doc, &base)?;
            let tool_shape = linked_shape(doc, &tool)?;
            let mut shape = backend()
                .section(&base_shape, &tool_shape)
                .map_err(|error| format!("section failed: {error}"))?;
            if bool_property(doc, id, "Refine", true) {
                if let Some(refined) = backend().refine(&shape) {
                    shape = refined.shape;
                }
            }
            // `Approximation` is deliberately unread: the seam has no parameter for
            // it (see `property_meta`).
            Ok(shape)
        })();
        store(doc, id, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::Document;
    use ferrocad_geom::ElementKind;
    use ferrocad_occt::OcctBackend;
    use ferrocad_types::{Rotation, Vector3};

    use crate::BOX_TYPE;

    /// Compose Part with OCCT (as an application would).
    fn setup() {
        crate::register(Arc::new(OcctBackend::new()));
    }

    fn stored_shape(doc: &Document, id: ObjectId) -> Shape {
        crate::shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
            .unwrap()
            .shape()
            .expect("the derived type produced a shape")
    }

    fn placement_of(doc: &Document, id: ObjectId) -> Placement {
        match doc.object(id).unwrap().properties.get("Placement") {
            Some(Property::Placement(placement)) => *placement,
            other => panic!("expected a Placement, got {other:?}"),
        }
    }

    /// A `Part::Box` of `size` cubed, at the origin, already recomputed.
    fn box_object(doc: &mut Document, name: &str, size: f64) -> ObjectId {
        let id = doc.add_object(name, BOX_TYPE);
        doc.set_property(id, "Length", Property::Float(size)).unwrap();
        doc.set_property(id, "Width", Property::Float(size)).unwrap();
        doc.set_property(id, "Height", Property::Float(size)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        id
    }

    #[test]
    fn registers_the_five_derived_part_types() {
        setup();
        for type_id in [
            REFINE_TYPE,
            REVERSE_TYPE,
            SCALE_TYPE,
            SECTION_TYPE,
            COMPOUND2_TYPE,
        ] {
            assert!(
                object_registry::is_registered(type_id),
                "{type_id} is not registered"
            );
        }
    }

    #[test]
    fn the_derived_types_declare_their_upstream_properties() {
        setup();
        let mut doc = Document::new();

        let refine = doc.add_object("DeclarationRefine", REFINE_TYPE);
        let object = doc.object(refine).unwrap();
        assert_eq!(
            object.properties.get("Source"),
            Some(&Property::Link(String::new()))
        );
        assert_eq!(object.properties.get("Refine"), Some(&Property::Bool(true)));

        let reverse = doc.add_object("DeclarationReverse", REVERSE_TYPE);
        let object = doc.object(reverse).unwrap();
        assert_eq!(
            object.properties.get("Source"),
            Some(&Property::Link(String::new()))
        );
        assert_eq!(
            object.properties.get("Placement"),
            Some(&Property::Placement(Placement::identity()))
        );

        let scale = doc.add_object("DeclarationScale", SCALE_TYPE);
        let object = doc.object(scale).unwrap();
        assert_eq!(
            object.properties.get("Base"),
            Some(&Property::Link(String::new()))
        );
        assert_eq!(object.properties.get("Uniform"), Some(&Property::Bool(true)));
        assert_eq!(
            object.properties.get("UniformScale"),
            Some(&Property::Float(1.0))
        );
        assert_eq!(object.properties.get("XScale"), Some(&Property::Float(1.0)));
        assert_eq!(object.properties.get("YScale"), Some(&Property::Float(1.0)));
        assert_eq!(object.properties.get("ZScale"), Some(&Property::Float(1.0)));

        let section = doc.add_object("DeclarationSection", SECTION_TYPE);
        let object = doc.object(section).unwrap();
        assert_eq!(
            object.properties.get("Base"),
            Some(&Property::Link(String::new()))
        );
        assert_eq!(
            object.properties.get("Tool"),
            Some(&Property::Link(String::new()))
        );
        assert_eq!(object.properties.get("Refine"), Some(&Property::Bool(true)));
        assert_eq!(
            object.properties.get("Approximation"),
            Some(&Property::Bool(false))
        );

        let compound = doc.add_object("DeclarationCompound2", COMPOUND2_TYPE);
        let object = doc.object(compound).unwrap();
        assert_eq!(
            object.properties.get("Links"),
            Some(&Property::LinkList(Vec::new()))
        );
    }

    #[test]
    fn a_part_refine_rebuilds_the_source_shape() {
        setup();
        let mut doc = Document::new();
        box_object(&mut doc, "RefineBase", 2.0);
        let id = doc.add_object("Refined", REFINE_TYPE);
        doc.set_property(id, "Source", Property::Link("RefineBase".to_string()))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().elements(&shape, ElementKind::Face).len(), 6);
    }

    #[test]
    fn a_part_reverse_reverses_and_mirrors_the_source_placement() {
        setup();
        let mut doc = Document::new();
        let base = box_object(&mut doc, "ReverseBase", 2.0);
        let placement = Placement::new(Vector3::new(5.0, 6.0, 7.0), Rotation::identity());
        doc.set_property(base, "Placement", Property::Placement(placement))
            .unwrap();
        doc.recompute().unwrap();

        let id = doc.add_object("Reversed", REVERSE_TYPE);
        doc.set_property(id, "Source", Property::Link("ReverseBase".to_string()))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        assert_eq!(placement_of(&doc, id), placement);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().elements(&shape, ElementKind::Face).len(), 6);
    }

    #[test]
    fn a_part_scale_uniformly_scales_the_base() {
        setup();
        let mut doc = Document::new();
        box_object(&mut doc, "UniformScaleBase", 2.0);
        let id = doc.add_object("Scaled", SCALE_TYPE);
        doc.set_property(id, "Base", Property::Link("UniformScaleBase".to_string()))
            .unwrap();
        doc.set_property(id, "UniformScale", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        let mass = backend().mass_properties(&shape).expect("a scaled solid");
        assert!((mass.volume - 64.0).abs() < 1e-6, "volume {}", mass.volume);
    }

    #[test]
    fn a_part_scale_non_uniformly_scales_the_base() {
        setup();
        let mut doc = Document::new();
        box_object(&mut doc, "PerAxisScaleBase", 2.0);
        let id = doc.add_object("Stretched", SCALE_TYPE);
        doc.set_property(id, "Base", Property::Link("PerAxisScaleBase".to_string()))
            .unwrap();
        doc.set_property(id, "Uniform", Property::Bool(false)).unwrap();
        doc.set_property(id, "XScale", Property::Float(2.0)).unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        let mass = backend().mass_properties(&shape).expect("a stretched solid");
        assert!((mass.volume - 16.0).abs() < 1e-6, "volume {}", mass.volume);
    }

    #[test]
    fn a_part_section_returns_the_intersection_edges() {
        setup();
        let mut doc = Document::new();
        box_object(&mut doc, "SectionBase", 10.0);
        let tool = box_object(&mut doc, "SectionTool", 10.0);
        doc.set_property(
            tool,
            "Placement",
            Property::Placement(Placement::new(Vector3::new(5.0, 5.0, 0.0), Rotation::identity())),
        )
        .unwrap();
        doc.recompute().unwrap();

        let id = doc.add_object("Sectioned", SECTION_TYPE);
        doc.set_property(id, "Base", Property::Link("SectionBase".to_string()))
            .unwrap();
        doc.set_property(id, "Tool", Property::Link("SectionTool".to_string()))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert!(
            !backend().elements(&shape, ElementKind::Edge).is_empty(),
            "a section of two overlapping boxes has edges"
        );
    }

    #[test]
    fn a_part_compound2_joins_its_links() {
        setup();
        let mut doc = Document::new();
        box_object(&mut doc, "Compound2Base", 2.0);
        let id = doc.add_object("Joined", COMPOUND2_TYPE);
        doc.set_property(
            id,
            "Links",
            Property::LinkList(vec!["Compound2Base".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(backend().children(&shape).len(), 1);
    }

    #[test]
    fn derived_types_without_a_source_are_invalid() {
        setup();
        let mut doc = Document::new();

        let refine = doc.add_object("MissingRefineSource", REFINE_TYPE);
        doc.set_property(refine, "Refine", Property::Bool(true)).unwrap();
        let reverse = doc.add_object("MissingReverseSource", REVERSE_TYPE);
        doc.set_property(reverse, "Source", Property::Link(String::new()))
            .unwrap();
        let scale = doc.add_object("MissingScaleBase", SCALE_TYPE);
        doc.set_property(scale, "Uniform", Property::Bool(true)).unwrap();
        let section = doc.add_object("MissingSectionBase", SECTION_TYPE);
        doc.set_property(section, "Approximation", Property::Bool(false))
            .unwrap();
        let compound = doc.add_object("MissingCompoundLinks", COMPOUND2_TYPE);
        doc.set_property(compound, "Links", Property::LinkList(Vec::new()))
            .unwrap();

        let _ = doc.recompute();
        for id in [refine, reverse, scale, section, compound] {
            assert!(
                doc.object(id).unwrap().invalid,
                "{} should be invalid without its source",
                doc.object(id).unwrap().name
            );
        }
    }
}
