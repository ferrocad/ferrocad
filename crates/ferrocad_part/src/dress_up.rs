//! The dress-up features: `Part::Fillet` and `Part::Chamfer`.
//!
//! Each is a parametric document object over a base object's shape:
//!
//! ```text
//! Box (Part::Feature)  ──Base──▶  Fillet (Part::Fillet)
//!    Shape                          Shape (output)
//!         ▲                              │
//!         └──────── GeometryBackend ─────┘  resolve(edge) → fillet → Shape
//! ```
//!
//! `Base` is a `PropertyLinkSub` — the object **name** plus the selected sub-element
//! names — so it is also the recompute dependency: changing the base (or its shape)
//! re-executes the feature. `execute` resolves each name through the base shape's
//! lineage first and the backend's positional names second (see
//! [`resolve_element_in`]), expands it to its tangent chain when `Propagate` is set,
//! runs the kernel operation, and writes the result to the output `Shape` property.
//!
//! A rebuild that cannot run (no base, no edges, a name that no longer resolves, a
//! kernel error) marks the object invalid and leaves `Shape` empty, the way FreeCAD
//! clears a feature that failed to recompute. A name that the base shape's lineage no
//! longer justifies fails here rather than moving to whatever edge now holds that
//! ordinal. The viewport sees that as a null shape; `DocumentObject::invalid` reports
//! it to a host.
//!
//! # Property surface
//!
//! | Feature | Property | Meaning |
//! | --- | --- | --- |
//! | both | `Base` | `LinkSub(object, [names])`; `names` is the selection |
//! | both | `Edges` | `StringList` selection override (wins when non-empty) |
//! | both | `Propagate` | expand each edge to its tangent chain (default `true`) |
//! | both | `Shape` | the rebuilt result (an output property) |
//! | `Part::Fillet` | `Radius` | the fillet radius (default `1.0`) |
//! | `Part::Chamfer` | `Distance` | the first chamfer distance (default `1.0`) |
//! | `Part::Chamfer` | `Distance2` | the second distance; `0` means symmetric |
//!
//! The `Edges` override differs from upstream FreeCAD, whose `Edges` carries
//! `(index, radius1, radius2)` triples. Here the per-edge radii live in `Radius` /
//! `Distance`, and `Edges` is a plain name list so a property editor or the F1 arc
//! scrubber can rewrite the selection without touching `Base`.
//!
//! # Example
//!
//! ```ignore
//! use ferrocad_core::{Document, Property};
//! use ferrocad_part::{make_shape_property, ShapeProperty};
//!
//! let mut doc = Document::new();
//! let box_id = doc.add_object("Box", "Part::Feature");
//! doc.set_property(box_id, "Shape", make_shape_property(ShapeProperty::new(shape)))?;
//!
//! let fillet = doc.add_object("Fillet", "Part::Fillet");
//! doc.set_property(fillet, "Base", Property::LinkSub("Box".into(), vec!["Edge1".into()]))?;
//! doc.set_property(fillet, "Radius", Property::Float(2.0))?;
//! doc.recompute()?; // the output Shape is the filleted box
//! ```

use ferrocad_core::object_registry::ObjectType;
use ferrocad_core::prop_status;
use ferrocad_core::{Document, ObjectId, Property};
use ferrocad_geom::{
    ElementKind, ElementRef, InvalidReason, Lineage, OperationFailure, Recovery, Shape,
};
use ferrocad_types::Placement;

use crate::shape_property::{
    ResolveElementError, ShapeProperty, make_shape_property, positional_name, resolve_element_in,
    shape_of,
};

/// `Part::Fillet`'s registered type id.
pub const FILLET_TYPE: &str = "Part::Fillet";
/// `Part::Chamfer`'s registered type id.
pub const CHAMFER_TYPE: &str = "Part::Chamfer";

/// The linked object plus its selected sub-elements.
const BASE: &str = "Base";
/// A plain-name override for the selection in [`BASE`].
const EDGES: &str = "Edges";
/// Expand each selected edge to its tangent-continuous chain.
const PROPAGATE: &str = "Propagate";
/// The rebuilt output.
const SHAPE: &str = "Shape";

/// `Part::Fillet`: round the selected edges of a base shape.
pub struct Fillet;

/// `Part::Chamfer`: bevel the selected edges of a base shape.
pub struct Chamfer;

impl ObjectType for Fillet {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            (BASE.to_string(), empty_link_sub(), prop_status::NONE),
            (
                EDGES.to_string(),
                Property::StringList(Vec::new()),
                prop_status::NONE,
            ),
            ("Radius".to_string(), crate::length(1.0), prop_status::NONE),
            (
                PROPAGATE.to_string(),
                Property::Bool(true),
                prop_status::NONE,
            ),
            placement_property(),
            (SHAPE.to_string(), output_shape(), prop_status::OUTPUT),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Base".to_string(), format!("Part fillet {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let result = rebuild(doc, id)
            .map_err(|(reason, message)| (input_failure(reason), message))
            .and_then(|request| {
                let radius = float_property(doc, id, "Radius").unwrap_or(1.0);
                if !(radius > 0.0) {
                    let message = "the fillet radius must be positive".to_string();
                    return Err((input_failure(InvalidReason::NonPositiveValue), message));
                }
                // An edge the base fillet itself created has no corner left to round.
                // Steer to the feature that already owns it rather than asking the
                // kernel to duplicate the round (and fail).
                if let Some(fillet) = existing_fillet_edge(doc, &request) {
                    let message = format!(
                        "the edge already belongs to the fillet {fillet}; adjust that feature instead"
                    );
                    return Err((
                        input_failure_with(
                            InvalidReason::FilletOnFilletEdge,
                            Recovery::AdjustExistingFillet { fillet },
                        ),
                        message,
                    ));
                }
                crate::backend()
                    .fillet(&request.source, &request.edges, radius)
                    // Keep the kernel's provenance: the new face is *generated* by the
                    // edge, which is what lets a later operation (or the UI) find the
                    // feature from the face it produced.
                    .map(|result| {
                        let shape = placed(doc, id, result.shape);
                        let mut history = result.history;
                        complete_history(&shape, &mut history);
                        (shape, lineage_from(&history))
                    })
                    .map_err(|error| fillet_failure(&request, radius, &error))
            });
        store(doc, id, result);
    }
}

impl ObjectType for Chamfer {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            (BASE.to_string(), empty_link_sub(), prop_status::NONE),
            (
                EDGES.to_string(),
                Property::StringList(Vec::new()),
                prop_status::NONE,
            ),
            (
                "Distance".to_string(),
                crate::length(1.0),
                prop_status::NONE,
            ),
            (
                "Distance2".to_string(),
                crate::length(0.0),
                prop_status::NONE,
            ),
            (
                PROPAGATE.to_string(),
                Property::Bool(true),
                prop_status::NONE,
            ),
            placement_property(),
            (SHAPE.to_string(), output_shape(), prop_status::OUTPUT),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Base".to_string(), format!("Part chamfer {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let result = rebuild(doc, id)
            .map_err(|(reason, message)| (input_failure(reason), message))
            .and_then(|request| {
                let distance = float_property(doc, id, "Distance").unwrap_or(1.0);
                if !(distance > 0.0) {
                    let message = "the chamfer distance must be positive".to_string();
                    return Err((input_failure(InvalidReason::NonPositiveValue), message));
                }
                // A second distance of zero (the default) means a symmetric chamfer.
                let second = float_property(doc, id, "Distance2").filter(|second| *second > 0.0);
                crate::backend()
                    .chamfer(&request.source, &request.edges, distance, second)
                    // The bevel face is generated by the edge, so record where it came
                    // from; the boolean features keep theirs for the same reason.
                    .map(|result| {
                        let shape = placed(doc, id, result.shape);
                        let mut history = result.history;
                        complete_history(&shape, &mut history);
                        (shape, lineage_from(&history))
                    })
                    .map_err(|error| {
                        let message = error.to_string();
                        (kernel_failure(&error), message)
                    })
            });
        store(doc, id, result);
    }
}

/// The base shape and the resolved edges a dress-up feature applies to.
struct Request {
    /// The base object's document name, so a recovery can name a feature.
    base: String,
    source: Shape,
    /// The base shape's lineage. Edge names are positional on `source`; the
    /// reverse map says which faces the base operation generated.
    lineage: Lineage,
    /// The edges the feature names, before [`Propagate`] expands them to their
    /// tangent chains. A recovery that talks about "the edge" means one of these.
    selected: Vec<ElementRef>,
    edges: Vec<ElementRef>,
}

/// The `Placement` every Part feature-shaped object carries.
///
/// A dress-up derives from `Part::Feature` upstream, so it is movable like any other
/// Part object. The rebuild runs on the base's already-placed geometry, so this is a
/// delta on top of that result, not a transform of the base.
fn placement_property() -> (String, Property, u32) {
    (
        "Placement".to_string(),
        Property::Placement(Placement::identity()),
        prop_status::NONE,
    )
}

/// Apply the feature's own `Placement` to a rebuilt shape.
/// `shape` placed by the object's own `Placement`, when it has one.
///
/// Every shape a feature stores is expressed in **document coordinates**: a primitive's
/// `execute` builds its box and then places it, and a dress-up places the kernel's result
/// the same way. The placement stays on the object as the record of what was applied, so
/// moving the object moves its shape on the next recompute instead of being ignored.
pub(crate) fn placed(doc: &Document, id: ObjectId, shape: Shape) -> Shape {
    match doc
        .object(id)
        .and_then(|object| object.properties.get("Placement"))
    {
        Some(Property::Placement(placement)) if *placement != Placement::identity() => {
            crate::backend().place(&shape, placement).unwrap_or(shape)
        }
        _ => shape,
    }
}

/// Read the inputs and resolve the edge names through the base shape's lineage.
fn rebuild(doc: &Document, id: ObjectId) -> Result<Request, (InvalidReason, String)> {
    let (object, linked) = base(doc, id)
        .map_err(|message| (InvalidReason::EmptySelection, message))?;
    if doc.object(id).is_some_and(|this| this.name == object) {
        let message = "a dress-up feature cannot use itself as its base".to_string();
        return Err((InvalidReason::Other(message.clone()), message));
    }
    let names = selection(doc, id, linked);
    if names.is_empty() {
        return Err((
            InvalidReason::EmptySelection,
            "the feature selects no edges".to_string(),
        ));
    }
    let (source, lineage) = source_shape(doc, &object)
        .map_err(|message| (InvalidReason::NullShape, message))?;
    let propagate = !matches!(property(doc, id, PROPAGATE), Some(Property::Bool(false)));

    let backend = crate::backend();
    let mut selected: Vec<ElementRef> = Vec::new();
    let mut edges: Vec<ElementRef> = Vec::new();
    for name in names {
        // An earlier selection's chain may already cover this edge; resolving and
        // walking it again would only repeat the enumeration.
        if edges.iter().any(|existing| existing.name == name) {
            continue;
        }
        let sub = resolve_element_in(&source, &lineage, &name).map_err(|error| {
            let message = match error {
                ResolveElementError::Retired => {
                    format!("{name} is not in the base shape's lineage (a retired or unknown name)")
                }
                ResolveElementError::NoShape | ResolveElementError::Missing => {
                    format!("{name} does not exist on the base shape")
                }
            };
            (InvalidReason::EdgeNotOnShape, message)
        })?;
        // The kernel and the chain walker speak the shape's own positional names, so a
        // sub-shape found through the lineage is relabelled with the name the source
        // shape gives it. Transient: the stored name is what resolved it, and nothing
        // here is persisted. Without that label a chain cannot be walked by name — and
        // keeping the stored name would be worse, since `Edge1` would then match the
        // *ordinal* edge in the walker, the very retarget this path exists to avoid.
        let local = positional_name(&source, &name, &sub);
        let walkable = propagate && local.is_some();
        let edge = ElementRef {
            shape: sub,
            name: local.unwrap_or(name),
        };
        if !selected.iter().any(|existing| existing.name == edge.name) {
            selected.push(edge.clone());
        }
        // A dress-up applies to the whole smooth chain, not to one segment of it.
        let candidates = if walkable {
            ferrocad_geom::tangent_chain(backend.as_ref(), &source, &edge)
        } else {
            vec![edge]
        };
        for candidate in candidates {
            if !edges.iter().any(|existing| existing.name == candidate.name) {
                edges.push(candidate);
            }
        }
    }

    Ok(Request {
        base: object,
        source,
        lineage,
        selected,
        edges,
    })
}

/// The `Base` link: the object name and its sub-element names.
fn base(doc: &Document, id: ObjectId) -> Result<(String, Vec<String>), String> {
    match property(doc, id, BASE) {
        Some(Property::LinkSub(object, elements)) if !object.is_empty() => {
            Ok((object.clone(), elements.clone()))
        }
        Some(Property::LinkSub(_, _)) => Err("the feature has no base object".to_string()),
        _ => Err("the feature has no Base link".to_string()),
    }
}

/// The selected edge names: `Edges` when set, otherwise `Base`'s sub-values.
fn selection(doc: &Document, id: ObjectId, linked: Vec<String>) -> Vec<String> {
    let listed = match property(doc, id, EDGES) {
        Some(Property::StringList(names)) => names.clone(),
        _ => Vec::new(),
    };
    let names = if listed.is_empty() { linked } else { listed };
    let mut unique = Vec::with_capacity(names.len());
    for name in names {
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique
}

/// The shape a linked object currently holds, plus the lineage stored beside it.
fn source_shape(doc: &Document, name: &str) -> Result<(Shape, Lineage), String> {
    let id = doc
        .get_by_name(name)
        .ok_or_else(|| format!("no object named {name}"))?;
    let property = doc
        .object(id)
        .and_then(|object| object.properties.get(SHAPE))
        .and_then(shape_of)
        .ok_or_else(|| format!("object {name} has no shape"))?;
    let shape = property
        .shape()
        .ok_or_else(|| format!("object {name} has no shape"))?;
    Ok((shape, property.lineage().clone()))
}

/// Store a rebuild's outcome: the shape and its lineage, or the invalid flag plus its
/// reason.
///
/// A failed rebuild keeps the last good shape. Blanking it made the dressed body
/// vanish from the viewport, which is the failure mode this workbench exists to
/// avoid: the user sees a hole in the model and has to guess what went wrong.
/// The object is `invalid`, and `getStatusString` reports the reason, so the
/// stale output is never mistaken for a fresh one. A feature that never built
/// has no earlier shape to keep; its output stays empty.
fn store(
    doc: &mut Document,
    id: ObjectId,
    result: Result<(Shape, Lineage), (OperationFailure, String)>,
) {
    match result {
        Ok((shape, lineage)) => {
            doc.set_property_raw(
                id,
                SHAPE,
                make_shape_property(ShapeProperty::with_lineage(shape, lineage)),
            );
        }
        // Keep `Shape` as it was: the last successful rebuild, or empty if there
        // never was one. The typed class and the reason survive for the host.
        Err((failure, reason)) => doc.mark_failed(id, failure, reason),
    }
}

/// The failure for input this workbench rejected before the kernel ran.
fn input_failure(reason: InvalidReason) -> OperationFailure {
    input_failure_with(reason, Recovery::RollBackOnly)
}

/// The failure for an input the workbench rejected, with the recovery it can
/// offer for this reason.
fn input_failure_with(reason: InvalidReason, recover: Recovery) -> OperationFailure {
    OperationFailure::InvalidGeometry { reason, recover }
}

/// Classify a fillet the kernel refused, upgrading a size-limited round to a
/// recoverable [`Recovery::ReduceRadius`].
///
/// The probe runs only after the requested radius failed: a smaller radius that
/// builds proves the failure was the size of the round, not a kernel defect. If
/// nothing smaller works, the original kernel record is kept.
fn fillet_failure(
    request: &Request,
    radius: f64,
    error: &ferrocad_geom::GeomError,
) -> (OperationFailure, String) {
    let backend = crate::backend();
    let kind = backend.classify(error);
    if matches!(&kind, ferrocad_geom::FailureKind::Kernel { .. }) {
        if let Some(max) = backend.max_fillet_radius(&request.source, &request.edges, radius) {
            if max > 0.0 && max < radius {
                let message = format!(
                    "the radius {radius} is larger than this edge allows; the largest that works is {max:.3}"
                );
                return (
                    input_failure_with(
                        InvalidReason::RadiusExceedsLocalCurvature,
                        Recovery::ReduceRadius { max },
                    ),
                    message,
                );
            }
        }
    }
    let message = error.to_string();
    (
        OperationFailure::from_kind(kind, backend.kernel_name()),
        message,
    )
}

/// The name of the `Part::Fillet` that already owns a selected edge, when the base
/// object is itself a fillet and the edge was introduced by it.
///
/// The fillet's lineage names the face it *generated*: an unchanged face is its own
/// producer (the identity entry `complete_history` adds), while the round's face is
/// produced by the filleted input edge. The round is bounded only by edges the fillet
/// created, so a selected edge on that face has no corner left to fillet. Working
/// from names keeps the check door-neutral (no kernel-side face comparison).
fn existing_fillet_edge(doc: &Document, request: &Request) -> Option<String> {
    let base_id = doc.get_by_name(&request.base)?;
    if doc.object(base_id)?.type_id != FILLET_TYPE {
        return None;
    }
    let backend = crate::backend();
    let mut round_edges: Vec<String> = Vec::new();
    for (face_name, producers) in request.lineage.reverse().iter() {
        if !face_name.starts_with(ElementKind::Face.prefix()) {
            continue;
        }
        // An unchanged face names itself; only a face with a different producer is
        // the round the fillet built.
        if producers.len() == 1 && producers[0] == face_name {
            continue;
        }
        let Some(face_shape) = backend.resolve(&request.source, face_name) else {
            continue;
        };
        let face = ElementRef {
            shape: face_shape,
            name: face_name.to_string(),
        };
        for edge in backend.ancestors(&request.source, &face, ElementKind::Edge) {
            round_edges.push(edge.name);
        }
    }
    // Only the edge the feature names decides this. A tangent chain may reach a round
    // seam from an edge the user picked on the flat body; refusing that would reject a
    // request the kernel builds.
    request
        .selected
        .iter()
        .any(|edge| round_edges.iter().any(|name| *name == edge.name))
        .then(|| request.base.clone())
}

/// The failure for a kernel error, classified by the active backend.
fn kernel_failure(error: &ferrocad_geom::GeomError) -> OperationFailure {
    let backend = crate::backend();
    OperationFailure::from_kind(backend.classify(error), backend.kernel_name())
}

/// Fold one operation's history into a fresh lineage under the default rules.
///
/// An empty history yields an empty lineage: no relation, no name.
fn lineage_from(history: &ferrocad_geom::History) -> Lineage {
    Lineage::from_history(history, ferrocad_geom::MapVersion::default())
}

/// Add identity relations for every element the operation left untouched.
///
/// A dress-up reports relations for the filleted edge only, so a map built from that
/// alone would mention one name and make every other name on the result look retired to
/// [`resolve_element_in`]. Identity entries keep the unmentioned elements resolving to
/// themselves. An element the operation did report as modified/generated is left out:
/// that relation is the provenance `ElementReverseMap` answers, and identity must not
/// shadow it.
fn complete_history(shape: &Shape, history: &mut ferrocad_geom::History) {
    let named: Vec<String> = history
        .modified
        .iter()
        .chain(&history.generated)
        .map(|(_, output)| output.name.clone())
        .collect();
    let mut additions = Vec::new();
    for kind in ElementKind::ALL {
        for element in crate::backend().elements(shape, kind) {
            if named.iter().any(|named| *named == element.name) {
                continue;
            }
            additions.push((element.clone(), element));
        }
    }
    history.identity.extend(additions);
}

fn property<'a>(doc: &'a Document, id: ObjectId, name: &str) -> Option<&'a Property> {
    doc.object(id)?.properties.get(name)
}

fn float_property(doc: &Document, id: ObjectId, name: &str) -> Option<f64> {
    match property(doc, id, name) {
        Some(Property::Float(value)) => Some(*value),
        Some(Property::Quantity(value)) => Some(value.value_mm()),
        _ => None,
    }
}

fn empty_link_sub() -> Property {
    Property::LinkSub(String::new(), Vec::new())
}

fn output_shape() -> Property {
    make_shape_property(ShapeProperty::empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::property_types;
    use ferrocad_geom::{ElementKind, InvalidReason, OperationFailure, Recovery, TessellationOptions};
    use ferrocad_occt::OcctBackend;
    use std::sync::Arc;

    fn setup() {
        crate::register(Arc::new(OcctBackend::new()));
    }

    /// A `Part::Feature` holding a fresh box.
    fn box_feature(doc: &mut Document, size: f64) -> ObjectId {
        let id = doc.add_object("Box", "Part::Feature");
        let shape = crate::make_box(size, size, size).unwrap();
        doc.set_property(id, SHAPE, make_shape_property(ShapeProperty::new(shape)))
            .unwrap();
        id
    }

    /// A lineage that binds `name` to `target`, as an operation that preserved the
    /// name across a rebuild would report it.
    fn lineage_binding(name: &str, target: &ElementRef) -> Lineage {
        let mut history = ferrocad_geom::History::default();
        history.modified.push((
            ElementRef {
                shape: target.shape.clone(),
                name: name.to_string(),
            },
            target.clone(),
        ));
        Lineage::from_history(&history, ferrocad_geom::MapVersion::default())
    }

    fn direct_fillet(shape: &Shape, edge: &ElementRef, radius: f64) -> Shape {
        crate::backend()
            .fillet(shape, std::slice::from_ref(edge), radius)
            .unwrap()
            .shape
    }

    fn stored_shape(doc: &Document, id: ObjectId) -> Option<Shape> {
        doc.object(id)?
            .properties
            .get(SHAPE)
            .and_then(shape_of)
            .and_then(|property| property.shape())
    }

    fn face_count(shape: &Shape) -> usize {
        crate::backend().elements(shape, ElementKind::Face).len()
    }

    /// The largest world X of the shape's tessellation.
    fn max_x(shape: &Shape) -> f32 {
        let mesh = crate::backend()
            .tessellate(shape, &TessellationOptions::absolute(1.0))
            .unwrap();
        mesh.positions
            .iter()
            .map(|position| position[0])
            .fold(f32::MIN, f32::max)
    }

    /// A coarse fingerprint of the tessellated geometry, to compare two rebuilds.
    fn fingerprint(shape: &Shape) -> f32 {
        let mesh = crate::backend()
            .tessellate(shape, &TessellationOptions::absolute(0.2))
            .unwrap();
        mesh.positions
            .iter()
            .map(|position| position[0] + position[1] + position[2])
            .sum()
    }

    fn add_fillet(doc: &mut Document, base: ObjectId, edges: &[&str]) -> ObjectId {
        let id = doc.add_object("Fillet", FILLET_TYPE);
        let base_name = doc.object(base).unwrap().name.clone();
        doc.set_property(
            id,
            BASE,
            Property::LinkSub(
                base_name,
                edges.iter().map(|name| name.to_string()).collect(),
            ),
        )
        .unwrap();
        id
    }

    #[test]
    fn registers_the_dress_up_object_types() {
        setup();
        assert!(property_types::contains(crate::TYPE_NAME));
        assert!(ferrocad_core::object_registry::is_registered(FILLET_TYPE));
        assert!(ferrocad_core::object_registry::is_registered(CHAMFER_TYPE));
    }

    #[test]
    fn a_fillet_keeps_the_provenance_of_the_face_it_creates() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.set_property(fillet, "Radius", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(fillet).unwrap().invalid);

        // The kernel reports the round as *generated* by the edge; the feature used to
        // throw that history away, leaving a positional map that could not say which
        // face came from where. Recorded, it is the link a later edit follows.
        let property = doc
            .object(fillet)
            .unwrap()
            .properties
            .get(SHAPE)
            .and_then(shape_of)
            .expect("the output shape property");
        let reverse = property.lineage().reverse();
        let produced: Vec<(&str, &[String])> = reverse
            .iter()
            .filter(|(output, inputs)| {
                output.starts_with("Face") && inputs.iter().any(|input| input == "Edge1")
            })
            .collect();
        assert_eq!(
            produced.len(),
            1,
            "exactly one face is generated by the filleted edge: {produced:?}"
        );
        // The unmentioned elements keep their own names, so a later feature still
        // resolves `Edge5` (and every unchanged face) rather than seeing it retired.
        assert!(
            reverse
                .iter()
                .any(|(output, inputs)| output == "Face1" && inputs == ["Face1"]),
            "an unchanged face resolves to itself"
        );
    }

    #[test]
    fn a_fillet_feature_fillets_the_linked_edge() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.set_property(fillet, "Radius", Property::Float(2.0))
            .unwrap();

        let executed = doc.recompute().unwrap();
        assert!(executed.contains(&fillet), "the feature recomputes");

        let object = doc.object(fillet).unwrap();
        assert!(!object.invalid, "the rebuild succeeded");
        let shape = stored_shape(&doc, fillet).expect("the output shape is set");
        assert_eq!(face_count(&shape), 7, "the fillet adds one face to a box");
        assert!(
            crate::backend().resolve(&shape, "Face1").is_some(),
            "the result is a real topology"
        );
    }

    #[test]
    fn changing_the_radius_rebuilds_the_shape() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.recompute().unwrap();
        let first = stored_shape(&doc, fillet).unwrap();

        doc.set_property(fillet, "Radius", Property::Float(3.0))
            .unwrap();
        assert_eq!(doc.recompute().unwrap(), vec![fillet]);
        let second = stored_shape(&doc, fillet).unwrap();

        assert!(
            !first.is_same(&second),
            "a new radius produces a new shape handle"
        );
        assert_eq!(face_count(&second), 7);
    }

    /// Editing a chamfer's distances must rebuild the solid **and** invalidate the display
    /// tessellation memo. A chamfer that only changed its properties would redraw at the old
    /// size; this pins the mesh to the rebuild, which is the seam the `ui-chamfer` figure was
    /// wrong about.
    #[test]
    fn editing_a_chamfers_distance_rebuilds_and_re_tessellates() {
        setup();
        let mut doc = Document::new();
        box_feature(&mut doc, 10.0);
        let chamfer = doc.add_object("Chamfer", CHAMFER_TYPE);
        doc.set_property(
            chamfer,
            BASE,
            Property::LinkSub("Box".to_string(), vec!["Edge1".to_string()]),
        )
        .unwrap();
        doc.set_property(chamfer, "Distance", Property::Float(2.0))
            .unwrap();
        doc.set_property(chamfer, "Distance2", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();

        // The engine's own path: the shape property's memoised display mesh.
        let before = shape_of(doc.object(chamfer).unwrap().properties.get(SHAPE).unwrap())
            .unwrap()
            .tessellate_rigid(0.2, 0.5)
            .unwrap()
            .0;
        let before_sum: f32 = before.positions.iter().map(|p| p[0] + p[1] + p[2]).sum();
        let first = stored_shape(&doc, chamfer).unwrap();

        doc.set_property(chamfer, "Distance", Property::Float(5.0))
            .unwrap();
        doc.recompute().unwrap();

        let second = stored_shape(&doc, chamfer).unwrap();
        assert!(
            !first.is_same(&second),
            "the edit produces a new shape handle"
        );
        assert_eq!(face_count(&second), 7);
        let after = shape_of(doc.object(chamfer).unwrap().properties.get(SHAPE).unwrap())
            .unwrap()
            .tessellate_rigid(0.2, 0.5)
            .unwrap()
            .0;
        let after_sum: f32 = after.positions.iter().map(|p| p[0] + p[1] + p[2]).sum();
        assert!(
            (before_sum - after_sum).abs() > 1e-3,
            "the display mesh reflects the edit: {before_sum} -> {after_sum}"
        );
    }

    #[test]
    fn the_feature_follows_changes_to_its_base_shape() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.recompute().unwrap();
        let small = max_x(&stored_shape(&doc, fillet).unwrap());
        assert!((small - 10.0).abs() < 0.5, "a 10 mm box: got {small}");

        // Replace the base with a 20 mm box; the dependency edge enforces the fillet.
        let shape = crate::make_box(20.0, 20.0, 20.0).unwrap();
        doc.set_property(
            box_id,
            SHAPE,
            make_shape_property(ShapeProperty::new(shape)),
        )
        .unwrap();
        doc.recompute().unwrap();
        let large = max_x(&stored_shape(&doc, fillet).unwrap());
        assert!(
            (large - 20.0).abs() < 0.5,
            "the fillet rebuilt: got {large}"
        );
    }

    #[test]
    fn a_chamfer_feature_bevels_the_linked_edge() {
        setup();
        let mut doc = Document::new();
        box_feature(&mut doc, 10.0);
        let chamfer = doc.add_object("Chamfer", CHAMFER_TYPE);
        doc.set_property(
            chamfer,
            BASE,
            Property::LinkSub("Box".to_string(), vec!["Edge1".to_string()]),
        )
        .unwrap();
        doc.set_property(chamfer, "Distance", Property::Float(2.0))
            .unwrap();

        doc.recompute().unwrap();
        let object = doc.object(chamfer).unwrap();
        assert!(!object.invalid);
        let shape = stored_shape(&doc, chamfer).unwrap();
        assert_eq!(face_count(&shape), 7, "the chamfer adds one face to a box");
    }

    #[test]
    fn a_second_distance_makes_the_chamfer_asymmetric() {
        setup();
        let mut doc = Document::new();
        box_feature(&mut doc, 10.0);
        let symmetric = doc.add_object("Symmetric", CHAMFER_TYPE);
        doc.set_property(
            symmetric,
            BASE,
            Property::LinkSub("Box".to_string(), vec!["Edge1".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        let symmetric_shape = stored_shape(&doc, symmetric).unwrap();

        let asymmetric = doc.add_object("Asymmetric", CHAMFER_TYPE);
        doc.set_property(
            asymmetric,
            BASE,
            Property::LinkSub("Box".to_string(), vec!["Edge1".to_string()]),
        )
        .unwrap();
        doc.set_property(asymmetric, "Distance2", Property::Float(3.0))
            .unwrap();
        doc.recompute().unwrap();
        let asymmetric_shape = stored_shape(&doc, asymmetric).unwrap();

        assert!(
            !symmetric_shape.is_same(&asymmetric_shape),
            "two distances bevel differently from one"
        );
        assert_eq!(face_count(&asymmetric_shape), 7);
    }

    #[test]
    fn a_missing_edge_marks_the_feature_invalid_and_leaves_a_null_shape() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge99"]);
        doc.recompute().unwrap();

        let object = doc.object(fillet).unwrap();
        assert!(object.invalid, "a missing edge fails the rebuild");
        assert_eq!(
            object.failure,
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::EdgeNotOnShape,
                recover: Recovery::RollBackOnly,
            }),
            "the name is not on the base shape"
        );
        assert!(
            stored_shape(&doc, fillet).is_none(),
            "the feature never built, so it has no shape to keep"
        );

        // Fixing the selection recovers on the next recompute.
        doc.set_property(
            fillet,
            BASE,
            Property::LinkSub("Box".to_string(), vec!["Edge1".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(fillet).unwrap().invalid);
        assert_eq!(face_count(&stored_shape(&doc, fillet).unwrap()), 7);
    }

    #[test]
    fn the_edges_property_overrides_the_base_selection() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &[]);
        doc.set_property(
            fillet,
            EDGES,
            Property::StringList(vec!["Edge2".to_string()]),
        )
        .unwrap();
        doc.set_property(fillet, "Radius", Property::Float(1.0))
            .unwrap();

        doc.recompute().unwrap();
        assert!(!doc.object(fillet).unwrap().invalid);
        assert_eq!(face_count(&stored_shape(&doc, fillet).unwrap()), 7);
    }

    #[test]
    fn undoing_a_radius_change_rebuilds_the_previous_shape() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.recompute().unwrap();
        let one = stored_shape(&doc, fillet).unwrap();
        let one_fingerprint = fingerprint(&one);

        doc.open_transaction_named("radius");
        doc.set_property(fillet, "Radius", Property::Float(3.0))
            .unwrap();
        doc.commit_transaction();
        doc.recompute().unwrap();
        let three = stored_shape(&doc, fillet).unwrap();
        assert!(
            (fingerprint(&three) - one_fingerprint).abs() > 1e-3,
            "a bigger radius is different geometry"
        );

        // Undo restores the property **and** schedules the rebuild, so the output is the
        // radius-1 shape again rather than the stale radius-3 one.
        assert!(doc.undo());
        assert_eq!(
            doc.object(fillet).unwrap().properties.get("Radius"),
            Some(&crate::length(1.0))
        );
        doc.recompute().unwrap();
        let reverted = stored_shape(&doc, fillet).unwrap();
        assert!(!reverted.is_same(&three), "the output was rebuilt");
        assert!(
            (fingerprint(&reverted) - one_fingerprint).abs() < 1e-3,
            "the rebuilt shape matches the radius-1 geometry"
        );

        assert!(doc.redo());
        doc.recompute().unwrap();
        let redone = stored_shape(&doc, fillet).unwrap();
        assert!(
            (fingerprint(&redone) - fingerprint(&three)).abs() < 1e-3,
            "redo rebuilds the radius-3 geometry"
        );
    }

    #[test]
    fn a_feature_without_a_base_is_invalid() {
        setup();
        let mut doc = Document::new();
        let fillet = doc.add_object("Fillet", FILLET_TYPE);
        doc.touch(fillet, false);
        doc.recompute().unwrap();
        assert!(doc.object(fillet).unwrap().invalid);
        assert!(stored_shape(&doc, fillet).is_none());
    }

    #[test]
    fn a_feature_cannot_use_itself_as_its_base() {
        setup();
        let mut doc = Document::new();
        let fillet = doc.add_object("Fillet", FILLET_TYPE);
        doc.set_property(
            fillet,
            BASE,
            Property::LinkSub("Fillet".to_string(), vec!["Edge1".to_string()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        assert!(doc.object(fillet).unwrap().invalid);
        assert!(stored_shape(&doc, fillet).is_none());
    }

    #[test]
    fn a_fillet_resolves_its_edge_through_the_base_lineage() {
        setup();
        let mut doc = Document::new();
        let shape = crate::make_box(10.0, 10.0, 10.0).unwrap();
        let edges = crate::backend().elements(&shape, ElementKind::Edge);
        // `Edge1` was preserved across some earlier operation and now means edge 5.
        let mapped = edges[4].clone();
        let box_id = doc.add_object("Box", "Part::Feature");
        doc.set_property(
            box_id,
            SHAPE,
            make_shape_property(ShapeProperty::with_lineage(
                shape.clone(),
                lineage_binding("Edge1", &mapped),
            )),
        )
        .unwrap();

        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.set_property(fillet, "Radius", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();

        assert!(!doc.object(fillet).unwrap().invalid, "the rebuild succeeded");
        let out = stored_shape(&doc, fillet).expect("the output shape is set");
        assert_eq!(face_count(&out), 7, "the fillet adds one face to a box");

        let expected = direct_fillet(&shape, &mapped, 2.0);
        let positional = direct_fillet(&shape, &edges[0], 2.0);
        assert!(
            (fingerprint(&expected) - fingerprint(&positional)).abs() > 1e-2,
            "the premise: the two edges fillet differently ({} vs {})",
            fingerprint(&expected),
            fingerprint(&positional)
        );
        assert!(
            (fingerprint(&out) - fingerprint(&expected)).abs() < 1e-2,
            "the mapped edge was filleted, not the edge its ordinal names ({} vs {})",
            fingerprint(&out),
            fingerprint(&expected)
        );
    }

    #[test]
    fn a_retired_edge_fails_instead_of_moving_to_another_edge() {
        setup();
        let mut doc = Document::new();
        let shape = crate::make_box(10.0, 10.0, 10.0).unwrap();
        let edges = crate::backend().elements(&shape, ElementKind::Edge);
        // A non-empty map that never mentions `Edge1`: a positional fallback would
        // silently dress whatever edge now has that ordinal.
        let box_id = doc.add_object("Box", "Part::Feature");
        doc.set_property(
            box_id,
            SHAPE,
            make_shape_property(ShapeProperty::with_lineage(
                shape,
                lineage_binding("Edge2", &edges[4]),
            )),
        )
        .unwrap();

        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.recompute().unwrap();

        assert!(
            doc.object(fillet).unwrap().invalid,
            "a name the lineage does not justify fails the rebuild"
        );
        assert!(
            stored_shape(&doc, fillet).is_none(),
            "the feature never built, so it is not filleted elsewhere either"
        );
    }

    #[test]
    fn a_negative_radius_is_rejected() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.set_property(fillet, "Radius", Property::Float(-1.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(doc.object(fillet).unwrap().invalid);
        assert!(stored_shape(&doc, fillet).is_none());
    }

    #[test]
    fn a_failed_rebuild_keeps_the_last_good_shape_and_reports_why() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.recompute().unwrap();
        let good = stored_shape(&doc, fillet).expect("the first rebuild produces a shape");
        let good_faces = face_count(&good);
        assert_eq!(good_faces, 7, "the premise: a filleted box");

        // A radius the workbench rejects. The rebuild fails, but the previously
        // filleted body stays in the document instead of vanishing.
        doc.set_property(fillet, "Radius", Property::Float(0.0))
            .unwrap();
        doc.recompute().unwrap();

        let object = doc.object(fillet).unwrap();
        assert!(object.invalid, "the rebuild failed");
        assert_eq!(
            object.error.as_deref(),
            Some("the fillet radius must be positive"),
            "the reason is kept for getStatusString"
        );
        assert_eq!(
            object.failure,
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::NonPositiveValue,
                recover: Recovery::RollBackOnly,
            }),
            "the workbench's own pre-check is a domain failure"
        );
        let kept = stored_shape(&doc, fillet).expect("the last good shape is kept");
        assert_eq!(face_count(&kept), good_faces, "the body did not disappear");

        // Fixing the input clears both the flag and the message.
        doc.set_property(fillet, "Radius", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();
        let object = doc.object(fillet).unwrap();
        assert!(!object.invalid);
        assert!(object.error.is_none(), "a good rebuild clears the reason");
        assert!(object.failure.is_none(), "a good rebuild clears the typed failure");
    }

    /// A radius the **kernel** refuses (not the workbench's own pre-check) also
    /// leaves the last good body in place, and the workbench proposes the largest
    /// radius that does build.
    ///
    /// This is the browser demo's `set_fillet_radius(12)` case, carried over when
    /// that demo was retired: on a 10 mm box the kernel cannot build a 12 mm round,
    /// but a smaller radius works, so the failure is a recoverable domain error, not
    /// a kernel defect.
    #[test]
    fn a_fillet_larger_than_the_edge_allows_reports_the_max() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.recompute().unwrap();
        let good = stored_shape(&doc, fillet).expect("the first rebuild produces a shape");
        let good_faces = face_count(&good);
        assert_eq!(good_faces, 7, "the premise: a filleted box");

        doc.set_property(fillet, "Radius", Property::Float(12.0))
            .unwrap();
        doc.recompute().unwrap();

        let object = doc.object(fillet).unwrap();
        assert!(object.invalid, "the kernel refused the 12 mm round");
        assert!(
            object.error.is_some(),
            "the refusal is reported for getStatusString"
        );
        let max = match &object.failure {
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::RadiusExceedsLocalCurvature,
                recover: Recovery::ReduceRadius { max },
            }) => *max,
            other => panic!("expected a radius recovery, got {other:?}"),
        };
        assert!(
            max > 0.0 && max < 12.0,
            "a working radius below the request: {max}"
        );
        let kept = stored_shape(&doc, fillet).expect("the last good shape is kept");
        assert_eq!(face_count(&kept), good_faces, "the body did not disappear");

        // The suggestion builds, and clears the failure.
        doc.set_property(fillet, "Radius", Property::Float(max))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(fillet).unwrap().invalid);
        assert_eq!(face_count(&stored_shape(&doc, fillet).unwrap()), 7);
    }

    #[test]
    fn an_empty_selection_is_reported_as_empty() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let fillet = add_fillet(&mut doc, box_id, &[]);
        doc.recompute().unwrap();

        assert_eq!(
            doc.object(fillet).unwrap().failure,
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::EmptySelection,
                recover: Recovery::RollBackOnly,
            }),
            "nothing was selected"
        );
    }

    #[test]
    fn a_fillet_on_a_fillet_edge_points_at_the_existing_feature() {
        setup();
        let mut doc = Document::new();
        let box_id = box_feature(&mut doc, 10.0);
        let first = add_fillet(&mut doc, box_id, &["Edge1"]);
        doc.set_property(first, "Radius", Property::Float(2.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(first).unwrap().invalid);

        let backend = crate::backend();
        let filleted = stored_shape(&doc, first).unwrap();
        let box_shape = stored_shape(&doc, box_id).unwrap();
        let box_edges = backend.elements(&box_shape, ElementKind::Edge);
        let output_edges = backend.elements(&filleted, ElementKind::Edge);
        // The face the first fillet generated, and therefore the edges that are part of
        // its round: an unchanged face is its own producer, the round is not.
        let property = doc
            .object(first)
            .unwrap()
            .properties
            .get(SHAPE)
            .and_then(shape_of)
            .expect("the output shape property");
        let round_face = property
            .lineage()
            .reverse()
            .iter()
            .find(|(name, producers)| {
                name.starts_with(ElementKind::Face.prefix())
                    && !(producers.len() == 1 && producers[0] == *name)
            })
            .map(|(name, _)| name.to_string())
            .expect("the fillet generates a round face");
        let face = ElementRef {
            shape: backend.resolve(&filleted, &round_face).unwrap(),
            name: round_face,
        };
        let generated = backend
            .ancestors(&filleted, &face, ElementKind::Edge)
            .into_iter()
            .next()
            .expect("the round face has edges")
            .name;

        let second = add_fillet(&mut doc, first, &[generated.as_str()]);
        doc.set_property(second, "Radius", Property::Float(1.0))
            .unwrap();
        doc.recompute().unwrap();

        let object = doc.object(second).unwrap();
        assert!(object.invalid, "a second fillet on the round is refused");
        let first_name = doc.object(first).unwrap().name.clone();
        assert_eq!(
            object.failure,
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::FilletOnFilletEdge,
                recover: Recovery::AdjustExistingFillet { fillet: first_name },
            }),
            "the recovery names the feature that owns the edge"
        );

        // A carried-through edge is still filletable: the check is about the edge,
        // not about the base being a fillet.
        let carried = output_edges
            .iter()
            .find(|edge| {
                box_edges
                    .iter()
                    .any(|input| backend.same_shape(&edge.shape, &input.shape))
            })
            .expect("the fillet keeps the box's other edges")
            .name
            .clone();
        let third = add_fillet(&mut doc, first, &[carried.as_str()]);
        doc.set_property(third, "Radius", Property::Float(1.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(
            !doc.object(third).unwrap().invalid,
            "an untouched edge still fillets"
        );
    }
}
