//! The document object model: names/labels, the dependency graph, extensions,
//! groups, expressions and observers.

use crate::geometry::{Placement, Rotation, Vector3};
use crate::{sanitize_name, Document, ObjectId, Observer, Property};
use std::sync::{Arc, Mutex};

#[test]
fn name_sanitization_and_uniqueness() {
    assert_eq!(sanitize_name("My Label"), "My_Label");
    assert_eq!(sanitize_name("abc\u{1}ef"), "abc_ef");
    assert_eq!(sanitize_name("5x"), "_5x");
    assert_eq!(sanitize_name(""), "_");

    let mut doc = Document::new();
    let a = doc.add_object("Label", "App::FeatureTest");
    let b = doc.add_object("Label", "App::FeatureTest");
    assert_eq!(doc.object(a).unwrap().name, "Label");
    assert_eq!(doc.object(a).unwrap().label, "Label");
    assert_eq!(doc.object(b).unwrap().name, "Label001");
    assert_eq!(doc.object(b).unwrap().label, "Label001");

    // Duplicate labels allowed: the requested label is kept verbatim.
    let c = doc.add_object_with("Label", "App::FeatureTest", true);
    assert_eq!(doc.object(c).unwrap().name, "Label002");
    assert_eq!(doc.object(c).unwrap().label, "Label");

    // Unique-label helper skips taken labels.
    assert_eq!(doc.unique_label("Label"), "Label002");
}

#[test]
fn recompute_is_dependency_ordered() {
    let mut doc = Document::new();
    let a = doc.add_object("Width", "App::Feature");
    let b = doc.add_object("Height", "App::Feature");
    let c = doc.add_object("Area", "App::Feature");

    doc.add_dependency(c, a);
    doc.add_dependency(c, b);

    let order = doc.recompute_order().expect("acyclic");
    let pos = |id| order.iter().position(|&x| x == id).unwrap();
    assert!(pos(c) > pos(a));
    assert!(pos(c) > pos(b));
}

#[test]
fn recompute_detects_cycles() {
    let mut doc = Document::new();
    let a = doc.add_object("A", "App::Feature");
    let b = doc.add_object("B", "App::Feature");
    doc.add_dependency(a, b);
    doc.add_dependency(b, a); // cycle

    assert!(doc.recompute_order().is_err());
}

#[test]
fn extensions_and_groups() {
    let mut doc = Document::new();
    let grp = doc.add_object("Group", "App::DocumentObjectGroup");
    let obj = doc.add_object("Obj", "App::DocumentObject");
    assert!(doc.is_group_like(grp));
    assert!(!doc.has_extension(obj, "App::GroupExtension"));

    doc.add_extension(obj, "App::GroupExtensionPython");
    assert!(doc.has_extension(obj, "App::GroupExtension"));
    assert!(doc.has_extension(obj, "App::GroupExtensionPython"));
    assert!(doc.is_group_like(obj));
}

#[test]
fn removing_object_drops_it_from_groups() {
    let mut doc = Document::new();
    let grp = doc.add_object("Group", "App::DocumentObjectGroup");
    let obj = doc.add_object("Obj", "App::DocumentObject");
    doc.set_property(grp, "Group", Property::LinkList(vec!["Obj".into(), "Obj".into()]))
        .unwrap();

    doc.remove_object(obj);
    match doc.object(grp).unwrap().properties.get("Group") {
        Some(Property::LinkList(links)) => assert!(links.is_empty()),
        other => panic!("expected empty LinkList, got {other:?}"),
    }
}

#[test]
fn expressions_recompute() {
    let mut doc = Document::new();
    let a = doc.add_object("A", "App::Feature");
    let b = doc.add_object("B", "App::Feature");
    let c = doc.add_object("C", "App::Feature");

    doc.set_property(a, "Width", Property::Float(10.0)).unwrap();
    doc.set_property(b, "Height", Property::Float(5.0)).unwrap();
    doc.set_expression(c, "Area", "A.Width * B.Height").unwrap();

    // `recompute` returns the objects it executed: `a` and `b` (touched by the
    // property writes) plus `c` (enforced as a touched dependent).
    assert_eq!(doc.recompute().unwrap().len(), 3);
    assert_eq!(
        doc.object(c).unwrap().properties.get("Area"),
        Some(&Property::Float(50.0))
    );
}

#[test]
fn nested_path_expressions_read_and_write() {
    let mut doc = Document::new();
    let src = doc.add_object("Src", "App::FeatureTest");
    let dst = doc.add_object("Dst", "App::FeatureTest");

    let angle = 10.0f64.to_radians();
    doc.set_property(
        src,
        "Placement",
        Property::Placement(Placement::new(
            Vector3::zero(),
            Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), angle),
        )),
    )
    .unwrap();

    // Read a nested path from another object and write it to a nested path.
    doc.set_expression(dst, "Placement.Rotation.Angle", "Src.Placement.Rotation.Angle")
        .unwrap();
    doc.recompute().unwrap();

    let placement_angle = |id| match doc.object(id).unwrap().properties.get("Placement") {
        Some(Property::Placement(p)) => p.rotation.angle(),
        other => panic!("expected a placement, got {other:?}"),
    };
    assert!((placement_angle(src) - placement_angle(dst)).abs() < 1e-12);

    // A deeper write into `Placement.Base.x`.
    doc.set_expression(dst, "Placement.Base.x", "12.5").unwrap();
    doc.recompute().unwrap();
    match doc.object(dst).unwrap().properties.get("Placement") {
        Some(Property::Placement(p)) => assert_eq!(p.base.x, 12.5),
        other => panic!("expected a placement, got {other:?}"),
    }
}

#[test]
fn cyclic_expression_uses_upstream_wording() {
    let mut doc = Document::new();
    let cube = doc.add_object("Cube", "App::FeatureTest");
    doc.set_property(cube, "Width", Property::Float(10.0)).unwrap();
    doc.set_property(cube, "Length", Property::Float(10.0)).unwrap();

    doc.set_expression(cube, "Length", "Width + 10mm").unwrap();
    let err = doc.set_expression(cube, "Width", "Length + 10mm").unwrap_err();
    assert_eq!(err, "Width reference creates a cyclic dependency.");
    // The rejected expression is not installed.
    assert_eq!(
        doc.object(cube).unwrap().expressions.get("Width").map(String::as_str),
        None
    );

    // A self-reference is a cycle as well (upstream `Width = Width + 1`).
    let err = doc.set_expression(cube, "Height", "Height + 1").unwrap_err();
    assert_eq!(err, "Height reference creates a cyclic dependency.");

    // A binding failure that is not a cycle keeps its own (non-cycle) message,
    // which the Python layer maps to `ValueError` rather than `RuntimeError`.
    let err = doc.set_expression(cube, "Length", "1 +").unwrap_err();
    assert!(!err.contains("cyclic"), "unexpected cycle wording in {err:?}");
}

#[test]
fn cyclic_expression_on_self_relative_nested_path() {
    let mut doc = Document::new();
    let cube = doc.add_object("Cube", "App::FeatureTest");
    doc.set_property(
        cube,
        "Placement",
        Property::Placement(Placement::new(Vector3::zero(), Rotation::identity())),
    )
    .unwrap();

    // Upstream regression_tests.test_CircularReference: two self-relative paths
    // on the same object that reference each other.
    doc.set_expression(cube, ".Placement.Base.x", ".Placement.Base.y + 10mm")
        .unwrap();
    let err = doc
        .set_expression(cube, ".Placement.Base.y", ".Placement.Base.x + 10mm")
        .unwrap_err();
    assert_eq!(err, ".Placement.Base.y reference creates a cyclic dependency.");

    // The surviving expression still evaluates; the dotted target path is written
    // back into the placement, and a second recompute is stable.
    doc.recompute().unwrap();
    let base_x = |doc: &Document| match doc.object(cube).unwrap().properties.get("Placement") {
        Some(Property::Placement(p)) => p.base.x,
        other => panic!("expected a placement, got {other:?}"),
    };
    let first = base_x(&doc);
    assert_eq!(first, 10.0);
    doc.recompute().unwrap();
    assert_eq!(base_x(&doc), first);
}

#[test]
fn root_and_topological_objects() {
    let mut doc = Document::new();
    let a = doc.add_object("A", "App::FeatureTest");
    let b = doc.add_object("B", "App::FeatureTest");
    let c = doc.add_object("C", "App::FeatureTest");
    // `a` depends on `b`, `b` depends on `c`.
    doc.set_property(a, "Link", Property::Link("B".into())).unwrap();
    doc.set_property(b, "Link", Property::Link("C".into())).unwrap();

    // Only `a` has no dependents.
    assert_eq!(doc.root_objects(), vec![a]);

    // `TopologicalSortedObjects` is dependents-first: a before b before c.
    let order = doc.topological_sorted_objects();
    let pos = |id| order.iter().position(|&x| x == id).unwrap();
    assert!(pos(a) < pos(b));
    assert!(pos(b) < pos(c));
}

#[test]
fn recompute_executes_the_feature_test_fixture() {
    let mut doc = Document::new();
    let id = doc.add_object("F", "App::FeatureTest");
    doc.set_property(id, "Integer", Property::Integer(1)).unwrap();
    let executed = doc.recompute().unwrap();
    assert_eq!(executed, vec![id]);
    let obj = doc.object(id).unwrap();
    assert_eq!(obj.properties.get("ExecCount"), Some(&Property::Integer(1)));
    assert_eq!(
        obj.properties.get("ExecResult"),
        Some(&Property::String("Exec".into()))
    );
}

#[test]
fn recompute_keeps_an_object_invalid_when_execute_fails() {
    use crate::object_registry::{self, ObjectType};

    /// An execute that always fails, the way a feature whose input went missing does.
    struct Failing;
    impl ObjectType for Failing {
        fn execute(&self, doc: &mut Document, id: ObjectId) {
            doc.mark_invalid(id);
        }
    }
    object_registry::register("Test::AlwaysFails", Arc::new(Failing));

    let mut doc = Document::new();
    let id = doc.add_object("Failing", "Test::AlwaysFails");
    doc.touch(id, false);
    doc.recompute().unwrap();
    assert!(
        doc.object(id).unwrap().invalid,
        "a failed execute stays invalid after the recompute that reported it"
    );

    // A later successful recompute clears it.
    struct Passing;
    impl ObjectType for Passing {}
    object_registry::register("Test::AlwaysFails", Arc::new(Passing));
    doc.touch(id, false);
    doc.recompute().unwrap();
    assert!(!doc.object(id).unwrap().invalid);
}

#[test]
fn a_typed_failure_is_kept_and_cleared() {
    use ferrocad_types::{InvalidReason, OperationFailure, Recovery};

    let mut doc = Document::new();
    let id = doc.add_object("Fillet", "App::FeatureTest");

    doc.mark_failed(
        id,
        OperationFailure::InvalidGeometry {
            reason: InvalidReason::NonPositiveValue,
            recover: Recovery::RollBackOnly,
        },
        "the fillet radius must be positive",
    );
    let object = doc.object(id).unwrap();
    assert!(object.invalid);
    assert_eq!(
        object.error.as_deref(),
        Some("the fillet radius must be positive"),
        "the FreeCAD projection is unchanged"
    );
    assert!(matches!(
        object.failure,
        Some(OperationFailure::InvalidGeometry {
            reason: InvalidReason::NonPositiveValue,
            ..
        })
    ));

    // A prose-only failure has no typed class.
    doc.mark_invalid_with(id, "a later failure");
    assert!(doc.object(id).unwrap().failure.is_none());

    // A successful execute clears the flag, the message and the class.
    doc.touch(id, false);
    doc.recompute().unwrap();
    let object = doc.object(id).unwrap();
    assert!(!object.invalid);
    assert!(object.error.is_none());
    assert!(object.failure.is_none());
}

#[test]
fn a_failed_feature_blocks_its_dependents() {
    use crate::object_registry::{self, ObjectType};
    use std::sync::atomic::{AtomicBool, Ordering};

    static FAIL: AtomicBool = AtomicBool::new(false);

    struct Failing;
    impl ObjectType for Failing {
        fn execute(&self, doc: &mut Document, id: ObjectId) {
            if FAIL.load(Ordering::Relaxed) {
                doc.mark_invalid_with(id, "upstream failed");
            }
        }
    }
    object_registry::register("Test::FailsOnDemand", Arc::new(Failing));

    let mut doc = Document::new();
    let parent = doc.add_object("Parent", "Test::FailsOnDemand");
    let child = doc.add_object("Child", "App::FeatureTest");
    doc.set_property(child, "Source1", Property::Link("Parent".into()))
        .unwrap();
    doc.touch(parent, false);
    doc.touch(child, false);

    FAIL.store(true, Ordering::Relaxed);
    let executed = doc.recompute().unwrap();
    assert_eq!(executed, vec![parent], "a failed feature's dependent does not run");
    assert!(doc.object(parent).unwrap().invalid);
    assert_eq!(
        doc.object(child).unwrap().properties.get("ExecCount"),
        Some(&Property::Integer(0)),
        "the dependent must not have executed against the failure"
    );
    assert!(
        doc.object(child).unwrap().must_execute,
        "the dependent stays dirty for a later recompute"
    );

    // Fix the upstream feature and recompute: the dependent now runs.
    FAIL.store(false, Ordering::Relaxed);
    doc.touch(parent, false);
    doc.recompute().unwrap();
    assert!(!doc.object(parent).unwrap().invalid);
    assert_eq!(
        doc.object(child).unwrap().properties.get("ExecCount"),
        Some(&Property::Integer(1)),
        "the dependent runs once its input is valid"
    );
}

#[test]
fn no_recompute_touches_dependents_without_executing_itself() {
    let mut doc = Document::new();
    let child = doc.add_object("Child", "App::FeatureTest");
    let parent = doc.add_object("Parent", "App::FeatureTest");
    // `parent` depends on `child`.
    doc.set_property(parent, "Source1", Property::Link("Child".into()))
        .unwrap();
    doc.recompute().unwrap();

    // `TypeNoRecompute` is not an output property, so changing it touches the
    // child, but the `NoRecompute` flag stops the child from being enforced.
    doc.set_property(child, "TypeNoRecompute", Property::Integer(2))
        .unwrap();
    let executed = doc.recompute().unwrap();
    assert_eq!(executed, vec![parent], "only the dependent should run");
    assert_eq!(
        doc.object(child).unwrap().properties.get("ExecCount"),
        Some(&Property::Integer(0))
    );
    assert_eq!(
        doc.object(parent).unwrap().properties.get("ExecCount"),
        Some(&Property::Integer(2))
    );
}

#[test]
fn touch_without_enforce_only_recomputes_dependents() {
    let mut doc = Document::new();
    let child = doc.add_object("Child", "App::FeatureTest");
    let parent = doc.add_object("Parent", "App::FeatureTest");
    doc.set_property(parent, "Source1", Property::Link("Child".into()))
        .unwrap();
    doc.recompute().unwrap();

    doc.touch(child, true); // `obj.touch("")`
    assert_eq!(doc.recompute().unwrap(), vec![parent]);

    doc.enforce_recompute(child); // `obj.enforceRecompute()`
    assert_eq!(doc.recompute().unwrap(), vec![child, parent]);
}

struct RecordingObserver {
    log: Arc<Mutex<Vec<String>>>,
}

impl Observer for RecordingObserver {
    fn on_object_added(&mut self, object: ObjectId) {
        self.log.lock().unwrap().push(format!("added:{object}"));
    }

    fn on_property_changed(
        &mut self,
        object: ObjectId,
        name: &str,
        _old: Option<&Property>,
        new: &Property,
    ) {
        self.log
            .lock()
            .unwrap()
            .push(format!("changed:{object}:{name}:{new:?}"));
    }
}

#[test]
fn observers_fire_on_changes() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut doc = Document::new();
    doc.add_observer(Box::new(RecordingObserver { log: log.clone() }));

    let a = doc.add_object("A", "App::Feature");
    doc.set_property(a, "Width", Property::Float(10.0)).unwrap();

    let log = log.lock().unwrap();
    assert!(log.iter().any(|e| e == "added:0"));
    assert!(log.iter().any(|e| e.starts_with("changed:0:Width:")));
}
