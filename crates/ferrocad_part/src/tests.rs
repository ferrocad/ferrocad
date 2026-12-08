use super::*;
use ferrocad_core::{Document, property_types};
use ferrocad_geom::{InvalidReason, OperationFailure};
use ferrocad_occt::OcctBackend;

/// Compose Part with OCCT (as an application would).
fn setup() {
    register(Arc::new(OcctBackend::new()));
}

#[test]
fn registers_the_property_and_object_types() {
    setup();
    assert!(property_types::contains("Part::PropertyPartShape"));
    assert!(object_registry::is_registered("Part::Feature"));
    assert!(object_registry::is_registered(BOX_TYPE));
}

#[test]
fn a_part_box_executes_into_a_box_shape() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("Box", BOX_TYPE);

    // The primitive exposes the properties upstream's Part::Box has.
    let object = doc.object(id).unwrap();
    assert_eq!(object.properties.get("Length"), Some(&length(10.0)));
    assert!(object.properties.get("Width").is_some());
    assert!(object.properties.get("Height").is_some());
    assert!(
        shape_of(object.properties.get("Shape").unwrap())
            .unwrap()
            .shape()
            .is_none(),
        "the shape is empty until the first recompute"
    );

    doc.set_property(id, "Length", Property::Float(3.0))
        .unwrap();
    doc.recompute().unwrap();
    let object = doc.object(id).unwrap();
    let shape = shape_of(object.properties.get("Shape").unwrap())
        .unwrap()
        .shape()
        .expect("a recompute builds the box");
    assert!(
        backend().resolve(&shape, "Face6").is_some(),
        "a box has six faces"
    );
}

#[test]
fn a_non_positive_box_is_marked_invalid() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("BadBox", BOX_TYPE);
    doc.set_property(id, "Height", Property::Float(0.0))
        .unwrap();
    let _ = doc.recompute();
    assert!(doc.object(id).unwrap().invalid);
}

#[test]
fn a_boolean_and_a_compound_carry_a_placement() {
    setup();
    let mut doc = Document::new();
    for type_id in [
        containers::FUSE_TYPE,
        containers::CUT_TYPE,
        containers::COMMON_TYPE,
        containers::MULTIFUSE_TYPE,
        containers::MULTICOMMON_TYPE,
        containers::COMPOUND_TYPE,
    ] {
        let id = doc.add_object(type_id, type_id);
        let placement = doc.object(id).unwrap().properties.get("Placement");
        assert!(
            matches!(placement, Some(Property::Placement(_))),
            "{type_id} has no Placement, so the shell cannot anchor or move it"
        );
    }
}

/// Two overlapping 10 mm boxes, recomputed and ready to link.
fn two_boxes(doc: &mut Document) {
    two_boxes_at(doc, 5.0, 0.0);
}

/// Two 10 mm boxes, the second offset by `(x, y)`, recomputed and ready to link.
fn two_boxes_at(doc: &mut Document, x: f64, y: f64) {
    for name in ["BoxA", "BoxB"] {
        let id = doc.add_object(name, BOX_TYPE);
        doc.set_property(id, "Length", Property::Float(10.0))
            .unwrap();
        doc.set_property(id, "Width", Property::Float(10.0))
            .unwrap();
        doc.set_property(id, "Height", Property::Float(10.0))
            .unwrap();
        let placement = if name == "BoxB" {
            Placement {
                base: ferrocad_types::Vector3::new(x, y, 0.0),
                rotation: ferrocad_types::Rotation::identity(),
            }
        } else {
            Placement::identity()
        };
        doc.set_property(id, "Placement", Property::Placement(placement))
            .unwrap();
    }
    doc.recompute().unwrap();
}

fn stored_shape(doc: &Document, id: ObjectId) -> Shape {
    shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
        .unwrap()
        .shape()
        .expect("the feature produced a shape")
}

#[test]
fn a_part_cylinder_executes_into_a_cylinder() {
    setup();
    let direct = backend()
        .make_cylinder(2.0, 10.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
        .expect("the seam builds a cylinder");
    assert!(backend().mass_properties(&direct).unwrap().volume > 0.0);
    let mut doc = Document::new();
    let id = doc.add_object("Cylinder", CYLINDER_TYPE);
    doc.set_property(id, "Radius", Property::Float(2.0))
        .unwrap();
    doc.recompute().unwrap();
    let shape = stored_shape(&doc, id);
    let mass = backend()
        .mass_properties(&shape)
        .expect("a cylinder has mass properties");
    assert!((mass.volume - std::f64::consts::PI * 4.0 * 10.0).abs() < 1e-6);
}

#[test]
fn a_part_sphere_executes_into_a_sphere() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("Sphere", SPHERE_TYPE);
    doc.set_property(id, "Radius", Property::Float(5.0))
        .unwrap();
    doc.recompute().unwrap();
    let object = doc.object(id).unwrap();
    assert!(!object.invalid);
    let shape = stored_shape(&doc, id);
    let mass = backend()
        .mass_properties(&shape)
        .expect("a sphere has mass properties");
    let expected = 4.0 / 3.0 * std::f64::consts::PI * 125.0;
    assert!((mass.volume - expected).abs() < 1e-6);
}

#[test]
fn a_part_cone_executes_into_a_cone() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("Cone", CONE_TYPE);
    doc.set_property(id, "Radius1", Property::Float(2.0))
        .unwrap();
    doc.set_property(id, "Radius2", Property::Float(1.0))
        .unwrap();
    doc.set_property(id, "Height", Property::Float(3.0))
        .unwrap();
    doc.recompute().unwrap();
    let object = doc.object(id).unwrap();
    assert!(!object.invalid);
    let shape = stored_shape(&doc, id);
    let mass = backend()
        .mass_properties(&shape)
        .expect("a cone has mass properties");
    let expected = std::f64::consts::PI * 3.0 / 3.0 * (4.0 + 2.0 + 1.0);
    assert!((mass.volume - expected).abs() < 1e-6);
}

#[test]
fn a_regular_polygon_executes_into_a_wire() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("Triangle", REGULAR_POLYGON_TYPE);
    doc.set_property(id, "Polygon", Property::Integer(3))
        .unwrap();
    doc.set_property(id, "Circumradius", Property::Float(1.0))
        .unwrap();
    doc.recompute().unwrap();
    assert!(!doc.object(id).unwrap().invalid);
    let shape = stored_shape(&doc, id);
    assert_eq!(
        backend()
            .elements(&shape, ferrocad_geom::ElementKind::Edge)
            .len(),
        3
    );
}

#[test]
fn a_regular_polygon_rebuilds_when_the_side_count_changes() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("Polygon", REGULAR_POLYGON_TYPE);
    doc.set_property(id, "Circumradius", Property::Float(1.0))
        .unwrap();
    doc.recompute().unwrap();
    doc.set_property(id, "Polygon", Property::Integer(8))
        .unwrap();
    doc.recompute().unwrap();
    let shape = stored_shape(&doc, id);
    assert_eq!(
        backend()
            .elements(&shape, ferrocad_geom::ElementKind::Edge)
            .len(),
        8
    );
}

#[test]
fn booleans_execute_from_linked_boxes() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);

    for (type_id, name) in [
        (FUSE_TYPE, "Fuse"),
        (CUT_TYPE, "Cut"),
        (COMMON_TYPE, "Common"),
    ] {
        let id = doc.add_object(name, type_id);
        doc.set_property(id, "Base", Property::Link("BoxA".into()))
            .unwrap();
        doc.set_property(id, "Tool", Property::Link("BoxB".into()))
            .unwrap();
        doc.recompute().unwrap();
        let shape = stored_shape(&doc, id);
        assert!(
            backend().resolve(&shape, "Face1").is_some(),
            "{name} produced a shape"
        );
        assert!(!doc.object(id).unwrap().invalid, "{name} is valid");
    }
}

#[test]
fn multi_booleans_fold_their_linked_boxes() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);

    for (type_id, name) in [
        (MULTIFUSE_TYPE, "MultiFuse"),
        (MULTICOMMON_TYPE, "MultiCommon"),
    ] {
        let id = doc.add_object(name, type_id);
        doc.set_property(
            id,
            "Shapes",
            Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        let shape = stored_shape(&doc, id);
        assert!(
            backend().resolve(&shape, "Face1").is_some(),
            "{name} produced a shape"
        );
        assert!(!doc.object(id).unwrap().invalid, "{name} is valid");
        if type_id == MULTIFUSE_TYPE {
            assert!(
                !stored_property(&doc, id).lineage().map().is_empty(),
                "{name} folds its operation histories into one lineage"
            );
        }
    }
}

/// Two 10 mm boxes face to face along X make one 10 × 10 × 20 solid, but the
/// kernel keeps the seam: ten faces. `Refine` — upstream's default — unifies the
/// coplanar pairs and leaves the six of a box.
#[test]
fn refine_unifies_the_seam_a_boolean_leaves() {
    setup();
    let mut doc = Document::new();
    two_boxes_at(&mut doc, 10.0, 0.0);

    let id = boolean(&mut doc, "Fuse", FUSE_TYPE);
    let refined = stored_shape(&doc, id);
    assert_eq!(
        backend()
            .elements(&refined, ferrocad_geom::ElementKind::Face)
            .len(),
        6,
        "Refine is on by default, so the seam is unified"
    );
    assert!(
        !stored_property(&doc, id).lineage().map().is_empty(),
        "the refine keeps the boolean's lineage"
    );
    assert!(
        backend().resolve(&refined, "Face1").is_some(),
        "a name recorded by the refine still resolves"
    );

    doc.set_property(id, "Refine", Property::Bool(false))
        .unwrap();
    doc.recompute().unwrap();
    let raw = stored_shape(&doc, id);
    assert_eq!(
        backend()
            .elements(&raw, ferrocad_geom::ElementKind::Face)
            .len(),
        10,
        "Refine off keeps the seam the fuse created"
    );
}

/// A `Part::Compound` of two overlapping boxes: the common of the children is
/// the 5 × 10 × 10 overlap, while the compound itself has no shared volume.
fn compound_of_two_overlapping_boxes(doc: &mut Document) -> ObjectId {
    two_boxes(doc);
    let id = doc.add_object("Compound", COMPOUND_TYPE);
    doc.set_property(
        id,
        "Links",
        Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
    )
    .unwrap();
    doc.recompute().unwrap();
    id
}

fn volume(shape: &Shape) -> f64 {
    backend()
        .mass_properties(shape)
        .expect("OCCT measures the shape")
        .volume
}

#[test]
fn a_lone_compound_multi_common_flattens_to_its_children() {
    setup();
    let mut doc = Document::new();
    let compound = compound_of_two_overlapping_boxes(&mut doc);

    let id = doc.add_object("Common", MULTICOMMON_TYPE);
    doc.set_property(id, "Shapes", Property::LinkList(vec!["Compound".into()]))
        .unwrap();
    doc.recompute().unwrap();
    let object = doc.object(id).unwrap();
    assert!(!object.invalid, "a lone compound is a valid multi-common");
    assert_eq!(
        object.properties.get("Behavior"),
        Some(&Property::Enumeration(
            vec![
                "CommonOfAllShapes".to_string(),
                "CommonOfFirstAndRest".to_string()
            ],
            0
        )),
        "Behavior defaults to CommonOfAllShapes"
    );
    let shape = stored_shape(&doc, id);
    assert!(
        (volume(&shape) - 500.0).abs() < 1e-6,
        "CommonOfAllShapes intersects the compound's children: {}",
        volume(&shape)
    );
    assert!(
        backend()
            .count_sub_shapes(&stored_shape(&doc, compound), "Solid")
            .unwrap()
            == 2,
        "the compound is untouched"
    );

    // `CommonOfFirstAndRest` takes the compound as one shape, so nothing is
    // flattened: the common of one shape is that shape.
    doc.set_property(
        id,
        "Behavior",
        Property::Enumeration(
            vec![
                "CommonOfAllShapes".to_string(),
                "CommonOfFirstAndRest".to_string(),
            ],
            1,
        ),
    )
    .unwrap();
    doc.recompute().unwrap();
    assert!(
        (volume(&stored_shape(&doc, id)) - 2000.0).abs() < 1e-6,
        "CommonOfFirstAndRest keeps the compound whole"
    );
}

#[test]
fn a_lone_compound_multi_fuse_flattens_to_its_children() {
    setup();
    let mut doc = Document::new();
    compound_of_two_overlapping_boxes(&mut doc);

    let id = doc.add_object("Fuse", MULTIFUSE_TYPE);
    doc.set_property(id, "Shapes", Property::LinkList(vec!["Compound".into()]))
        .unwrap();
    doc.recompute().unwrap();
    assert!(
        !doc.object(id).unwrap().invalid,
        "the fuse of the children runs"
    );
    let shape = stored_shape(&doc, id);
    assert!(
        (volume(&shape) - 1500.0).abs() < 1e-6,
        "the union of the children is 2 × 1000 − the 500 overlap: {}",
        volume(&shape)
    );
}

#[test]
fn a_multi_fuse_needs_two_shapes() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);

    let id = doc.add_object("Fuse", MULTIFUSE_TYPE);
    doc.set_property(id, "Shapes", Property::LinkList(vec!["BoxA".into()]))
        .unwrap();
    let _ = doc.recompute();
    let object = doc.object(id).unwrap();
    assert!(object.invalid, "upstream refuses fewer than two shapes");
    assert!(
        matches!(
            object.failure,
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::EmptySelection,
                ..
            })
        ),
        "the arity refusal is a domain failure: {:?}",
        object.failure
    );
    assert!(
        stored_property(&doc, id).shape().is_none(),
        "a feature that never built keeps an empty output"
    );
}

#[test]
fn a_compound_contains_its_linked_shapes() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);

    let id = doc.add_object("Compound", COMPOUND_TYPE);
    doc.set_property(
        id,
        "Links",
        Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
    )
    .unwrap();
    doc.recompute().unwrap();
    let shape = stored_shape(&doc, id);
    assert_eq!(
        backend()
            .elements(&shape, ferrocad_geom::ElementKind::Solid)
            .len(),
        2
    );
}

#[test]
fn a_boolean_without_tools_is_invalid() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);
    let id = doc.add_object("Lonely", FUSE_TYPE);
    doc.set_property(id, "Base", Property::Link("BoxA".into()))
        .unwrap();
    let _ = doc.recompute();
    let object = doc.object(id).unwrap();
    assert!(object.invalid);
    assert!(
        matches!(
            object.failure,
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::EmptySelection,
                ..
            })
        ),
        "a missing Tool link is a domain failure: {:?}",
        object.failure
    );
    assert!(stored_property(&doc, id).shape().is_none());
}

/// F5: a rebuild that starts failing keeps the last good body and reports the
/// typed domain failure; it does not blank the viewport.
#[test]
fn a_failed_cut_keeps_the_last_good_shape() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);
    let id = boolean(&mut doc, "Cut", CUT_TYPE);
    let before = volume(&stored_shape(&doc, id));

    // Point the Tool at an object that is not in the document: a document-level
    // rejection, so the class is `InvalidGeometry`, not `Kernel`.
    doc.set_property(id, "Tool", Property::Link("Missing".into()))
        .unwrap();
    let _ = doc.recompute();

    let object = doc.object(id).unwrap();
    assert!(object.invalid, "the cut no longer rebuilds");
    match object.failure.as_ref().expect("a typed failure") {
        OperationFailure::InvalidGeometry { reason, .. } => assert!(
            matches!(reason, InvalidReason::Other(what) if what.contains("Missing")),
            "a dangling link is a domain failure: {reason:?}"
        ),
        other => panic!("expected InvalidGeometry, got {other:?}"),
    }
    let after = volume(&stored_shape(&doc, id));
    assert!(
        (after - before).abs() < 1e-9,
        "the last good cut is kept: {before} vs {after}"
    );
}

#[test]
fn a_failed_compound_keeps_the_last_good_shape() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);
    let id = doc.add_object("Compound", COMPOUND_TYPE);
    doc.set_property(
        id,
        "Links",
        Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
    )
    .unwrap();
    doc.recompute().unwrap();
    let before = backend()
        .count_sub_shapes(&stored_shape(&doc, id), "Solid")
        .unwrap();

    doc.set_property(id, "Links", Property::LinkList(Vec::new()))
        .unwrap();
    let _ = doc.recompute();

    let object = doc.object(id).unwrap();
    assert!(object.invalid);
    assert!(
        matches!(
            object.failure,
            Some(OperationFailure::InvalidGeometry {
                reason: InvalidReason::EmptySelection,
                ..
            })
        ),
        "an empty Links list is a domain failure: {:?}",
        object.failure
    );
    let after = backend()
        .count_sub_shapes(&stored_shape(&doc, id), "Solid")
        .unwrap();
    assert_eq!(after, before, "the last good compound is kept");
}

#[test]
fn a_part_feature_gets_shape_and_placement() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("box", "Part::Feature");
    let object = doc.object(id).unwrap();
    assert!(object.properties.get("Shape").is_some());
    assert_eq!(
        object.properties.get("Placement"),
        Some(&Property::Placement(Placement::identity()))
    );
}

#[test]
fn a_shape_round_trips_through_the_property() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("box", "Part::Feature");

    let shape = make_box(10.0, 10.0, 10.0).unwrap();
    doc.set_property(id, "Shape", make_shape_property(ShapeProperty::new(shape)))
        .unwrap();

    let stored = doc.object(id).unwrap().properties.get("Shape").unwrap();
    let recovered = shape_of(stored).unwrap().shape().unwrap();
    assert!(backend().resolve(&recovered, "Face1").is_some());
}

#[test]
fn writing_a_placement_moves_a_part_features_shape() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("box", "Part::Feature");
    let shape = make_box(10.0, 10.0, 10.0).unwrap();
    doc.set_property(id, "Shape", make_shape_property(ShapeProperty::new(shape)))
        .unwrap();

    let before = backend().bounds(&stored_shape(&doc, id)).expect("bounds");
    let moved = Placement::new(
        Vector3::new(5.0, 0.0, 0.0),
        ferrocad_types::Rotation::identity(),
    );
    doc.set_property(id, "Placement", Property::Placement(moved))
        .unwrap();
    let after = backend().bounds(&stored_shape(&doc, id)).expect("bounds");

    assert!(
        (after.0.x - before.0.x - 5.0).abs() < 1e-9,
        "the placement write moved the geometry: {before:?} -> {after:?}"
    );
    // The re-bake keeps the datum the placement names, so `Shape.Placement` reports
    // the write and a later move composes from it rather than from the origin.
    assert_eq!(stored_property(&doc, id).placement(), moved);
}

/// A boolean is a Part feature too: its own `Placement` moves the result.
///
/// `Part::Fuse`/`Cut` composed their operands (whose stored shapes already carry their
/// own placements) but never applied their own `Placement`, so moving a boolean result
/// recorded the datum and left the geometry behind — unlike primitives, dress-ups and
/// compounds. The fold now places what it stores.
#[test]
fn a_boolean_applies_its_own_placement() {
    setup();
    let mut doc = Document::new();
    two_boxes_at(&mut doc, 5.0, 0.0);

    for (type_id, name) in [(FUSE_TYPE, "Fuse"), (CUT_TYPE, "Cut")] {
        let id = boolean(&mut doc, name, type_id);
        let before = backend().bounds(&stored_shape(&doc, id)).expect("bounds");
        let moved = Placement::new(
            Vector3::new(100.0, 0.0, 0.0),
            ferrocad_types::Rotation::identity(),
        );
        doc.set_property(id, "Placement", Property::Placement(moved))
            .unwrap();
        doc.recompute().unwrap();
        let after = backend().bounds(&stored_shape(&doc, id)).expect("bounds");

        assert!(
            (after.0.x - before.0.x - 100.0).abs() < 1e-6,
            "{name}: the placement moved the geometry: {before:?} -> {after:?}"
        );
    }
}

fn object_placement(doc: &Document, id: ObjectId) -> Placement {
    match doc
        .object(id)
        .and_then(|object| object.properties.get("Placement"))
    {
        Some(Property::Placement(placement)) => *placement,
        _ => Placement::identity(),
    }
}

#[test]
fn assigning_a_world_shape_resets_a_moved_features_placement() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("box", "Part::Feature");
    let moved = Placement::new(
        Vector3::new(5.0, 0.0, 0.0),
        ferrocad_types::Rotation::identity(),
    );
    doc.set_property(id, "Placement", Property::Placement(moved))
        .unwrap();

    // A local (identity-placed) shape is world-space geometry, so the object adopts
    // its transform and the datum goes back to the origin.
    doc.set_property(
        id,
        "Shape",
        make_shape_property(ShapeProperty::new(make_box(10.0, 10.0, 10.0).unwrap())),
    )
    .unwrap();
    assert_eq!(object_placement(&doc, id), Placement::identity());
}

#[test]
fn assigning_a_placed_shape_adopts_its_placement() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("box", "Part::Feature");
    let placement = Placement::new(
        Vector3::new(3.0, 0.0, 0.0),
        ferrocad_types::Rotation::identity(),
    );
    let placed = backend()
        .place(&make_box(10.0, 10.0, 10.0).unwrap(), &placement)
        .unwrap();

    doc.set_property(
        id,
        "Shape",
        make_shape_property(ShapeProperty::with_placement(placed, placement)),
    )
    .unwrap();
    assert_eq!(object_placement(&doc, id), placement);
}

#[test]
fn a_python_feature_bakes_its_placement_into_an_assigned_local_shape() {
    setup();
    let mut doc = Document::new();
    let id = doc.add_object("proxy", "Part::Feature");
    let placement = Placement::new(
        Vector3::new(2.0, 0.0, 0.0),
        ferrocad_types::Rotation::identity(),
    );
    doc.set_property(id, "Placement", Property::Placement(placement))
        .unwrap();
    // A proxy assigns local geometry during a recompute. Write it raw so the plain
    // feature rule does not reset the placement first, then run the Python-feature
    // half the object type calls.
    doc.set_property_raw(
        id,
        "Shape",
        make_shape_property(ShapeProperty::new(make_box(2.0, 3.0, 4.0).unwrap())),
    );
    sync_shape_and_placement(&mut doc, id, "Shape", true);

    assert_eq!(stored_property(&doc, id).placement(), placement);
    let bounds = backend().bounds(&stored_shape(&doc, id)).expect("bounds");
    assert!(
        (bounds.0.x - 2.0).abs() < 1e-9,
        "the placement is baked into the geometry: {bounds:?}"
    );
}

#[test]
fn a_shape_persists_through_json() {
    setup();
    let shape = make_box(10.0, 10.0, 10.0).unwrap();
    let value = make_shape_property(ShapeProperty::new(shape));

    let json = serde_json::to_string(&value).unwrap();
    let back: Property = serde_json::from_str(&json).unwrap();
    let recovered = shape_of(&back).unwrap().shape().unwrap();
    assert!(backend().resolve(&recovered, "Face6").is_some());
}

#[test]
fn an_empty_shape_property_round_trips() {
    setup();
    let value = make_shape_property(ShapeProperty::empty());
    let json = serde_json::to_string(&value).unwrap();
    let back: Property = serde_json::from_str(&json).unwrap();
    assert!(shape_of(&back).unwrap().shape().is_none());
}

/// The `ShapeProperty` stored under `id`'s `Shape`.
fn stored_property(doc: &Document, id: ObjectId) -> &ShapeProperty {
    shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
        .expect("the Shape property is a ShapeProperty")
}

/// Whether `name` is a backend positional name (`Face6`, `Edge12`, `Vertex3`, …).
fn is_positional_name(name: &str) -> bool {
    ["Solid", "Shell", "Face", "Wire", "Edge", "Vertex"]
        .iter()
        .any(|prefix| {
            name.strip_prefix(prefix)
                .and_then(|ordinal| ordinal.parse::<usize>().ok())
                .is_some_and(|ordinal| ordinal >= 1)
        })
}

fn boolean(doc: &mut Document, name: &str, type_id: &str) -> ObjectId {
    let id = doc.add_object(name, type_id);
    doc.set_property(id, "Base", Property::Link("BoxA".into()))
        .unwrap();
    doc.set_property(id, "Tool", Property::Link("BoxB".into()))
        .unwrap();
    doc.recompute().unwrap();
    id
}

#[test]
fn booleans_store_a_positional_lineage() {
    setup();
    let mut doc = Document::new();
    // Corner overlap: the cut keeps more output names than the tool deletes, so
    // both maps survive the fold's retire-by-name pass.
    two_boxes_at(&mut doc, 5.0, 5.0);

    for (type_id, name) in [(FUSE_TYPE, "Fuse"), (CUT_TYPE, "Cut")] {
        let id = boolean(&mut doc, name, type_id);
        let property = stored_property(&doc, id);
        let lineage = property.lineage();

        assert!(
            !lineage.map().is_empty(),
            "{name} kept a non-empty forward map"
        );
        assert!(
            !lineage.reverse().is_empty(),
            "{name} kept a non-empty reverse map"
        );
        assert_eq!(lineage.version(), &ferrocad_geom::MapVersion::default());

        let mut faces = 0;
        for (element, _) in lineage.map().iter() {
            assert!(
                is_positional_name(element),
                "{name} forward key {element:?} is a positional name"
            );
            if element.starts_with("Face") {
                faces += 1;
            }
        }
        assert!(faces > 0, "{name} names faces");

        for (output, inputs) in lineage.reverse().iter() {
            assert!(
                is_positional_name(output),
                "{name} reverse key {output:?} is a positional name"
            );
            assert!(!inputs.is_empty(), "{name} {output} has a producer");
            for input in inputs {
                assert!(
                    is_positional_name(input),
                    "{name} producer {input:?} is a positional name"
                );
            }
        }
    }
}

#[test]
fn a_boolean_lineage_survives_a_json_round_trip() {
    setup();
    let mut doc = Document::new();
    two_boxes_at(&mut doc, 5.0, 5.0);
    let id = boolean(&mut doc, "Fuse", FUSE_TYPE);

    let original = stored_property(&doc, id).lineage().clone();
    assert!(!original.map().is_empty());
    assert!(!original.reverse().is_empty());

    let value = doc
        .object(id)
        .unwrap()
        .properties
        .get("Shape")
        .unwrap()
        .clone();
    let json = serde_json::to_string(&value).unwrap();
    let back: Property = serde_json::from_str(&json).unwrap();
    let restored = shape_of(&back).unwrap();
    assert!(restored.shape().is_some(), "the shape survives");

    let lineage = restored.lineage();
    assert_eq!(lineage.version(), original.version());
    assert_eq!(lineage.map().len(), original.map().len());
    assert_eq!(
        lineage
            .map()
            .iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        original
            .map()
            .iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        "the forward names round-trip"
    );
    assert_eq!(
        lineage
            .reverse()
            .iter()
            .map(|(output, inputs)| (output, inputs.to_vec()))
            .collect::<Vec<_>>(),
        original
            .reverse()
            .iter()
            .map(|(output, inputs)| (output, inputs.to_vec()))
            .collect::<Vec<_>>(),
        "the reverse relations round-trip"
    );
    assert!(
        lineage
            .map()
            .iter()
            .any(|(name, _)| name.starts_with("Face")),
        "the restored map still names faces"
    );
}

#[test]
fn legacy_raw_brep_still_restores() {
    setup();
    let shape = make_box(10.0, 10.0, 10.0).unwrap();
    let raw = backend().save_shape(&shape);
    assert!(!raw.is_empty());
    assert!(!raw.starts_with(b"FCSHPROP"), "raw BREP is not enveloped");

    let restored =
        property_types::restore_extension(TYPE_NAME, &raw).expect("legacy raw BREP loads");
    let property = restored
        .as_any()
        .downcast_ref::<ShapeProperty>()
        .expect("restores a ShapeProperty");
    assert!(
        property.lineage().map().is_empty(),
        "legacy bytes carry no lineage"
    );
    assert!(property.lineage().reverse().is_empty());
    let shape = property.shape().expect("the legacy shape");
    assert!(backend().resolve(&shape, "Face6").is_some());
}

#[test]
fn an_empty_history_leaves_the_lineage_empty() {
    setup();
    let mut doc = Document::new();
    two_boxes(&mut doc);

    let id = doc.add_object("Compound", COMPOUND_TYPE);
    doc.set_property(
        id,
        "Links",
        Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
    )
    .unwrap();
    doc.recompute().unwrap();

    let property = stored_property(&doc, id);
    assert!(property.lineage().map().is_empty());
    assert!(property.lineage().reverse().is_empty());
}
