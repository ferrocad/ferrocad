//! End-to-end: the **Box tool** — the zero-mouse primitive and C2's field strip.
//!
//! Two promises are pinned here, both through the paths the window uses:
//!
//! ```text
//! Part_Box ──▶ {"tool": "box"}          (the command arms the tool; Search still runs it)
//! FieldStrip ──▶ Tool::set_field("w")   (a typed value is the tool's value)
//!   ──▶ Enter ──▶ InteractionCommit {box, create, [w, l, h, x, y, z]}
//!   ──▶ the edition's `interaction` hook ──▶ one Part::Feature, one transaction
//! ```
//!
//! It needs OCCT, like the other edition round trips.

use std::sync::{Mutex, Once};

use ferrocad_shell_python::python;
use ferrocad_stage::gizmo::ManipulatorFrame;
use ferrocad_stage::{
    BoxTool, CreationHost, HoverTarget, MouseButton, PointerEvent, PointerKind, Snap, TargetKind,
    Tool, ToolMode,
};
use ferrocad_types::Vector3;

/// The tests share one interpreter and one document registry.
static TEST_LOCK: Mutex<()> = Mutex::new(());

static BOOT: Once = Once::new();

fn boot() {
    BOOT.call_once(|| {
        ferrocad_combined_py::register_builtins();
        python::configure("ferrocad_parametric", &[], &[], false);
    });
    python::bootstrap().expect("boot the edition");
}

fn evaluate(code: &str) -> String {
    let result = python::evaluate(code).expect("the interpreter ran");
    assert!(result.ok, "{code} failed:\n{}", result.output);
    result.output
}

#[test]
fn the_box_command_arms_the_tool_instead_of_creating_immediately() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(
        r#"
if FreeCAD.getDocument("BoxToolArms"):
    FreeCAD.closeDocument("BoxToolArms")
doc = FreeCAD.newDocument("BoxToolArms")
FreeCAD.setActiveDocument("BoxToolArms")
print("ok")
"#,
    );

    // The command stays registered (Search and the app menu reach it), and what it does
    // is arm the tool: the old behaviour created a box the moment it was clicked, which
    // is exactly the button the creation pill replaced.
    let outcome = python::run_command("Part_Box").expect("the command ran");
    assert!(outcome.ok, "{}", outcome.error);
    assert_eq!(outcome.tool.as_deref(), Some("box"), "{outcome:?}");
    let objects = evaluate("print(len(doc.Objects))");
    assert_eq!(objects.trim(), "0", "arming writes nothing");
}

#[test]
fn a_typed_width_resizes_the_committed_box() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(
        r#"
if FreeCAD.getDocument("BoxToolFields"):
    FreeCAD.closeDocument("BoxToolFields")
doc = FreeCAD.newDocument("BoxToolFields")
FreeCAD.setActiveDocument("BoxToolFields")
print("ok")
"#,
    );

    // The tool is registered by the edition's own contributions (`Part_Box` names it).
    let mut tool = BoxTool::new();
    assert_eq!(tool.size(), [20.0, 20.0, 20.0]);
    assert_eq!(
        tool.status()
            .fields
            .iter()
            .map(|field| field.value.as_str())
            .collect::<Vec<_>>(),
        vec!["20.00", "20.00", "20.00"]
    );

    // A typed width is the tool's value, and the commit carries it.
    assert!(tool.set_field("w", "30"), "the tool accepts 30 mm");
    let commit = tool.finish().expect("Enter commits the box");
    assert!(commit.creates);
    assert_eq!(commit.manipulator, "box");
    assert_eq!(&commit.values[0..3], &[30.0, 20.0, 20.0]);

    let applied = python::apply_interaction(&commit, "").expect("the hook ran");
    assert!(applied.ok, "the box create failed: {}", applied.error);

    let measured = evaluate(
        r#"
import Part
box = doc.getObject("Box")
assert box is not None, [obj.Name for obj in doc.Objects]
bounds = box.Shape.BoundBox
assert abs(bounds.XLength - 30.0) < 1e-9, bounds.XLength
assert abs(bounds.YLength - 20.0) < 1e-9, bounds.YLength
assert abs(bounds.ZLength - 20.0) < 1e-9, bounds.ZLength
print("ok")
"#,
    );
    assert_eq!(measured.trim(), "ok", "{measured}");

    // One undo removes it: the hook writes in one named transaction.
    let undone = evaluate(
        r#"
doc.undo()
doc.recompute()
assert doc.getObject("Box") is None, [obj.Name for obj in doc.Objects]
print("ok")
"#,
    );
    assert_eq!(undone.trim(), "ok", "{undone}");
}

#[test]
fn the_zero_mouse_path_places_the_box_at_the_workplane_origin() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(
        r#"
if FreeCAD.getDocument("BoxToolZeroMouse"):
    FreeCAD.closeDocument("BoxToolZeroMouse")
doc = FreeCAD.newDocument("BoxToolZeroMouse")
FreeCAD.setActiveDocument("BoxToolZeroMouse")
print("ok")
"#,
    );

    // No pointer at all: the tool is armed, the strip's numbers are the input, and
    // `Enter` commits at the placement origin (the world/workplane origin here).
    let mut tool = BoxTool::new();
    assert_eq!(tool.status().points, 0, "nothing is placed");
    let commit = tool.finish().expect("Enter commits with no click");
    assert_eq!(&commit.values[3..6], &[0.0, 0.0, 0.0]);

    let applied = python::apply_interaction(&commit, "").expect("the hook ran");
    assert!(applied.ok, "the box create failed: {}", applied.error);
    let placed = evaluate(
        r#"
box = doc.getObject("Box")
origin = box.Placement.Base
assert abs(origin.x) < 1e-9 and abs(origin.y) < 1e-9 and abs(origin.z) < 1e-9, origin
print("ok")
"#,
    );
    assert_eq!(placed.trim(), "ok", "{placed}");
}

/// A box pressed onto a face can **add** material or **cut** it, in one transaction.
///
/// The tool binds the face on the press and exposes the mode segment; the edition turns
/// the commit into a hidden box plus a `Part::Fuse`/`Part::Cut` over the host, so the
/// host is consumed and the result is the only body drawn.
#[test]
fn a_face_hosted_box_adds_or_cuts_in_one_transaction() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(
        r#"
if FreeCAD.getDocument("BoxToolHosted"):
    FreeCAD.closeDocument("BoxToolHosted")
doc = FreeCAD.newDocument("BoxToolHosted")
FreeCAD.setActiveDocument("BoxToolHosted")
import ferrocad_parametric as part
part.makeBox(20, 20, 20, name="HostAdd")
part.makeBox(20, 20, 20, name="HostCut")
print("ok")
"#,
    );

    let target = HoverTarget {
        frame: ManipulatorFrame {
            origin: Vector3::new(5.0, 5.0, 20.0),
            basis: [
                Vector3::new(1.0, 0.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
            ],
        },
        host: Some(CreationHost::element(0, "Face6")),
        kind: TargetKind::Face,
    };
    let press = || PointerEvent {
        kind: PointerKind::Down,
        position: [0, 0],
        button: Some(MouseButton::Left),
        hit: None,
        projection: None,
    };
    let snap = |point: [f32; 3]| Snap {
        point,
        kind: ferrocad_stage::SnapKind::Point,
        local: None,
        major: false,
    };

    // Add: a 5 mm cube sits on the top face.
    let mut add = BoxTool::new();
    assert!(add.set_field("w", "5"));
    assert!(add.set_field("l", "5"));
    assert!(add.set_field("h", "5"));
    add.hover(Some(&target));
    add.on_event(&press(), Some(snap([5.0, 5.0, 20.0])));
    assert_eq!(add.status().mode, Some(ToolMode::Add));
    assert!(add.status().mode_switchable, "the face is the host");
    let mut commit = add.finish().expect("an add commit");
    commit.host.as_mut().unwrap().object = Some("HostAdd".to_string());
    let applied = python::apply_interaction(&commit, "").expect("the hook ran");
    assert!(applied.ok, "add failed: {}", applied.error);
    let measured = evaluate(
        r#"
add = doc.getObject("HostAdd_Add")
assert add is not None, [obj.Name for obj in doc.Objects]
assert abs(add.Shape.Volume - (20**3 + 5**3)) < 1e-6, add.Shape.Volume
drawable = list(doc.drawableObjects())
assert "HostAdd" not in drawable, drawable
assert "HostAdd_Box" not in drawable, drawable
assert "HostAdd_Add" in drawable, drawable
print("add")
"#,
    );
    assert!(measured.contains("add"), "{measured}");

    // Cut: the mode segment flips the normal, so a 5 mm cube pockets the face.
    let mut cut = BoxTool::new();
    assert!(cut.set_field("w", "5"));
    assert!(cut.set_field("l", "5"));
    assert!(cut.set_field("h", "5"));
    cut.hover(Some(&target));
    cut.on_event(&press(), Some(snap([5.0, 5.0, 20.0])));
    assert!(cut.set_mode(ToolMode::Cut), "a face-hosted box can cut");
    let mut commit = cut.finish().expect("a cut commit");
    assert_eq!(commit.action, ferrocad_stage::interaction::box_tool::BOX_ACTION_CUT);
    commit.host.as_mut().unwrap().object = Some("HostCut".to_string());
    let applied = python::apply_interaction(&commit, "").expect("the hook ran");
    assert!(applied.ok, "cut failed: {}", applied.error);
    let measured = evaluate(
        r#"
pocket = doc.getObject("HostCut_Cut")
assert pocket is not None, [obj.Name for obj in doc.Objects]
assert abs(pocket.Shape.Volume - (20**3 - 5**3)) < 1e-6, pocket.Shape.Volume
drawable = list(doc.drawableObjects())
assert "HostCut" not in drawable, drawable
assert "HostCut_Box" not in drawable, drawable
assert "HostCut_Cut" in drawable, drawable
print("cut")
"#,
    );
    assert!(measured.contains("cut"), "{measured}");
}

/// A cut pockets the **same footprint** the add would have filled.
///
/// The cut used to flip the placement frame (`u` and `n`) to keep it right-handed while
/// growing into the body, which mirrored the footprint across the anchor: switching
/// `⊕ Add` → `⊖ Cut` moved the box to the other side of the click. The commit now keeps
/// the face frame and sends a negative height, and the edition moves the corner by `n·h`.
/// The removed material is therefore the box the preview showed, on the add side of the
/// anchor — asserted here on the *difference* between the host and the result, which is the
/// only way to see where the pocket actually went.
#[test]
fn a_hosted_cut_removes_the_box_the_preview_showed() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(
        r#"
if FreeCAD.getDocument("BoxToolFootprint"):
    FreeCAD.closeDocument("BoxToolFootprint")
doc = FreeCAD.newDocument("BoxToolFootprint")
FreeCAD.setActiveDocument("BoxToolFootprint")
import ferrocad_parametric as part
part.makeBox(20, 20, 20, name="Footprint")
print("ok")
"#,
    );

    let target = HoverTarget {
        frame: ManipulatorFrame {
            origin: Vector3::new(5.0, 5.0, 20.0),
            basis: [
                Vector3::new(1.0, 0.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
            ],
        },
        host: Some(CreationHost::element(0, "Face6")),
        kind: TargetKind::Face,
    };
    let press = || PointerEvent {
        kind: PointerKind::Down,
        position: [0, 0],
        button: Some(MouseButton::Left),
        hit: None,
        projection: None,
    };
    let snap = |point: [f32; 3]| Snap {
        point,
        kind: ferrocad_stage::SnapKind::Point,
        local: None,
        major: false,
    };

    let mut cut = BoxTool::new();
    assert!(cut.set_field("w", "5"));
    assert!(cut.set_field("l", "5"));
    assert!(cut.set_field("h", "5"));
    cut.hover(Some(&target));
    cut.on_event(&press(), Some(snap([5.0, 5.0, 20.0])));
    assert!(cut.set_mode(ToolMode::Cut));
    let mut commit = cut.finish().expect("a cut commit");
    assert_eq!(commit.values[2], -5.0, "the height is signed into the body");
    commit.host.as_mut().unwrap().object = Some("Footprint".to_string());
    let applied = python::apply_interaction(&commit, "").expect("the hook ran");
    assert!(applied.ok, "cut failed: {}", applied.error);

    let measured = evaluate(
        r#"
host = doc.getObject("Footprint")
result = doc.getObject("Footprint_Cut")
assert result is not None, [obj.Name for obj in doc.Objects]
# The removed material is exactly the box the tool previewed: 5 mm wide, 5 mm long and
# 5 mm deep, growing from the anchor along +u/+v and into the body along -n.
removed = host.Shape.copy().cut(result.Shape)
assert abs(removed.Volume - 5**3) < 1e-6, removed.Volume
bb = removed.BoundBox
assert abs(bb.XMin - 5.0) < 1e-6 and abs(bb.XMax - 10.0) < 1e-6, (bb.XMin, bb.XMax)
assert abs(bb.YMin - 5.0) < 1e-6 and abs(bb.YMax - 10.0) < 1e-6, (bb.YMin, bb.YMax)
assert abs(bb.ZMin - 15.0) < 1e-6 and abs(bb.ZMax - 20.0) < 1e-6, (bb.ZMin, bb.ZMax)
print("footprint")
"#,
    );
    assert!(measured.contains("footprint"), "{measured}");
}

/// A free box (no host) is built in the **active workplane's frame**, not the world one.
///
/// `Part.makeBox` is axis-aligned, so a box committed on an `XZ`, `YZ` or datum workplane
/// used to land as an unrotated box at the same corner while the ghost was drawn in the
/// plane. The frame the tool commits is now honoured for the unhosted case too.
#[test]
fn a_free_box_honours_a_rotated_workplane() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(
        r#"
if FreeCAD.getDocument("BoxToolFrame"):
    FreeCAD.closeDocument("BoxToolFrame")
doc = FreeCAD.newDocument("BoxToolFrame")
FreeCAD.setActiveDocument("BoxToolFrame")
import ferrocad_parametric as part
# A 90° frame about Z: u = +Y, v = -X, n = +Z. A 2 × 3 × 4 box from the origin therefore
# spans x ∈ [-3, 0], y ∈ [0, 2], z ∈ [0, 4] — no axis-aligned box has that bbox.
applied = part._create_box([2.0, 3.0, 4.0, 0.0, 0.0, 0.0,
                            0.0, 1.0, 0.0,
                            -1.0, 0.0, 0.0,
                            0.0, 0.0, 1.0])
assert applied['ok'], applied
box = doc.getObject(applied['feature'])
bb = box.Shape.BoundBox
assert abs(bb.XMin + 3.0) < 1e-9 and abs(bb.XMax) < 1e-9, (bb.XMin, bb.XMax)
assert abs(bb.YMin) < 1e-9 and abs(bb.YMax - 2.0) < 1e-9, (bb.YMin, bb.YMax)
assert abs(bb.ZMin) < 1e-9 and abs(bb.ZMax - 4.0) < 1e-9, (bb.ZMin, bb.ZMax)
print("frame")
"#,
    );
}

/// A hosted box on a **moved** body fuses/cuts where the preview showed.
///
/// Every stored shape is in document coordinates (each object's `execute` applies its
/// `Placement`), so a boolean composes placed operands. The hosted path used to convert
/// the tool into the host's *local* frame and copy the host's placement onto the result,
/// which double-counted the move: on a body at x = 50 the added cube landed at x = 5
/// (detached) and the cut removed nothing. Identity-placed hosts hid it.
#[test]
fn a_hosted_box_on_a_moved_body_lands_at_the_world_frame() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(
        r#"
if FreeCAD.getDocument("BoxToolMoved"):
    FreeCAD.closeDocument("BoxToolMoved")
doc = FreeCAD.newDocument("BoxToolMoved")
FreeCAD.setActiveDocument("BoxToolMoved")
import ferrocad_parametric as part

add_host = part.makeBox(20, 20, 20, name="MovedAdd")
add_host.Placement = FreeCAD.Placement(FreeCAD.Vector(50, 0, 0))
doc.recompute()
add_base = add_host.Shape.copy()
add = part._create_box(
    [5.0, 5.0, 5.0, 55.0, 5.0, 20.0,
     1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
    host={'object': add_host, 'element': 'Face6'},
)
assert add['ok'], add
fuse = doc.getObject(add['feature'])
assert abs(fuse.Shape.Volume - (20**3 + 5**3)) < 1e-6, fuse.Shape.Volume
added = fuse.Shape.cut(add_base)
bb = added.BoundBox
assert abs(bb.XMin - 55.0) < 1e-6 and abs(bb.XMax - 60.0) < 1e-6, (bb.XMin, bb.XMax)
assert abs(bb.ZMin - 20.0) < 1e-6 and abs(bb.ZMax - 25.0) < 1e-6, (bb.ZMin, bb.ZMax)

cut_host = part.makeBox(20, 20, 20, name="MovedCut")
cut_host.Placement = FreeCAD.Placement(FreeCAD.Vector(50, 0, 0))
doc.recompute()
cut_base = cut_host.Shape.copy()
cut = part._create_box(
    [5.0, 5.0, -5.0, 55.0, 5.0, 20.0,
     1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
    host={'object': cut_host, 'element': 'Face6'},
    cut=True,
)
assert cut['ok'], cut
pocket = doc.getObject(cut['feature'])
assert abs(pocket.Shape.Volume - (20**3 - 5**3)) < 1e-6, pocket.Shape.Volume
removed = cut_base.cut(pocket.Shape)
bb = removed.BoundBox
assert abs(bb.XMin - 55.0) < 1e-6 and abs(bb.XMax - 60.0) < 1e-6, (bb.XMin, bb.XMax)
assert abs(bb.ZMin - 15.0) < 1e-6 and abs(bb.ZMax - 20.0) < 1e-6, (bb.ZMin, bb.ZMax)
print("moved")
"#,
    );
}
