//! The Sculpt edition composes: one interpreter, the built-in modules, the app
//! script's commands and the bundle's document model.
//!
//! It boots the way the desktop boots — `ferrocad_combined_py::register_builtins`
//! before any interpreter starts, then `python::configure("ferrocad_sculpt", …)` —
//! so the script, the modules and the engine share one `ferrocad_core` registry.
//! Importing the `.abi3.so` modules instead would give the test a second core and
//! measure nothing.
//!
//! Two things are under test: the edition's own startup sample (a cage, its skin
//! and the body that nests them) and the command surface the app script registers.
//! Both need OCCT.

use std::sync::{Mutex, Once};

use ferrocad_shell_python::python;

/// The tests share one interpreter and one document registry.
static TEST_LOCK: Mutex<()> = Mutex::new(());

/// The modules must be registered before the interpreter starts.
static BOOT: Once = Once::new();

fn boot() {
    BOOT.call_once(|| {
        ferrocad_combined_py::register_builtins();
        // `gui = true` mirrors the desktop: `FreeCAD.GuiUp` is set, so the app
        // script's command registration runs the same path. No window or GPU is
        // involved (this is the headless console surface).
        python::configure("ferrocad_sculpt", &[], &[], true);
    });
    python::bootstrap().expect("boot the edition");
}

/// Run a script on the console surface and return its output.
fn evaluate(code: &str) -> String {
    let result = python::evaluate(code).expect("the interpreter ran");
    assert!(result.ok, "{code} failed:\n{}", result.output);
    result.output
}

/// A fresh document, so each test starts from a known one.
const FRESH_DOCUMENT: &str = r#"
import FreeCAD
for name in ("SculptEdition", "SculptEdition2"):
    if FreeCAD.getDocument(name) is not None:
        FreeCAD.closeDocument(name)
"#;

#[test]
fn the_modified_flag_tracks_edits_and_saves() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    let path = std::env::temp_dir().join("ferrocad_modified_flag_test.ferrocad");
    let quoted = format!("{:?}", path.to_string_lossy());
    let output = evaluate(&format!(
        r#"
import FreeCAD
if FreeCAD.getDocument("Dirty") is not None:
    FreeCAD.closeDocument("Dirty")
doc = FreeCAD.newDocument("Dirty")
assert doc.Modified is False, "a new document is clean"
doc.addObject("App::FeaturePython", "Body")
assert doc.Modified is True, "adding an object is an edit"
doc.saveAs({quoted})
assert doc.Modified is False, "saving clears the flag"
FreeCAD.closeDocument("Dirty")
print("ok")
"#
    ));
    assert_eq!(output.trim(), "ok");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn the_edition_registers_sample_metadata() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    let samples = python::samples().expect("samples answer");
    let sculpt = samples
        .iter()
        .find(|sample| sample.id == "sculpt")
        .expect("the sculpt sample");
    assert_eq!(sculpt.ops, 4, "the cage, skin, nest and level-2 steps");
    assert_eq!(sculpt.size, [30.0, 30.0, 30.0], "the sample's cage");
    // Sculpt imports Parametric, so its sample is offered beside it.
    let parametric = samples
        .iter()
        .find(|sample| sample.id == "parametric")
        .expect("the parametric sample");
    assert_eq!(parametric.ops, 3);
    assert_eq!(parametric.size, [10.0, 10.0, 10.0]);
}

#[test]
fn the_edition_boots_a_sculpted_sample() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    let output = evaluate(
        r#"
import FreeCAD
import ferrocad_shell
from Sculpt import role_of
reply = ferrocad_shell.load_sample("sculpt")
sample = FreeCAD.ActiveDocument
assert sample is not None, reply
cage = sample.getObject("SculptCage")
skin = sample.getObject("SculptSkin")
body = sample.getObject("SculptBody")
assert cage is not None and skin is not None and body is not None, sample.Objects
assert cage.TypeId == "Mesh::FeaturePython", cage.TypeId
assert skin.TypeId == "Part::FeaturePython", skin.TypeId
assert role_of(body, cage) == "support", role_of(body, cage)
assert role_of(body, skin) == "base", role_of(body, skin)
assert body.Shape.isValid(), body.getStatusString()
assert body.Shape.ShapeType == "Solid", body.Shape.ShapeType
assert body.Shape.Volume > 0.0, body.Shape.Volume
print("sample ok", round(body.Shape.Volume, 3))
"#,
    );
    assert!(output.contains("sample ok"), "{output}");
}

#[test]
fn the_cage_grip_contract_reaches_the_document() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(FRESH_DOCUMENT);
    let output = evaluate(
        r#"
import json
import FreeCAD, FerroCAD
import Sculpt

import ferrocad_shell

doc = FreeCAD.newDocument("SculptEdition")
points, faces = Sculpt.box_cage(20, 20, 20)
cage = Sculpt.makeCage(doc, "Cage", points, faces, levels=1)
skin = Sculpt.makeSkin(doc, "Skin", cage)
doc.recompute()

# The display hook the edition registered publishes the control points the grip
# reads: the surface is part 0, then one `PointN` part per control point.
row = FerroCAD.display_mesh(cage)
assert row is not None, "the cage has no display row"
point_names = [name for name in row["parts"] if name.startswith("Point")]
assert point_names == ["Point%d" % index for index in range(8)], row["parts"]
assert row["vertex_parts"][:8] == [
    row["parts"].index(name) for name in point_names
], row["vertex_parts"]

# The commit the grip produces: cage_point/move, Point6, the new world position.
before = skin.Shape.Volume
reply = json.loads(
    ferrocad_shell.interaction(
        "Cage", "cage_point", "move", "Point6", json.dumps([40.0, 20.0, 20.0])
    )
)
assert reply is not None and reply["ok"], reply
assert abs(cage.CagePoints[6].x - 40.0) < 1e-9, cage.CagePoints[6]
assert skin.Shape.Volume > before, (before, skin.Shape.Volume)
assert skin.Shape.isValid(), skin.getStatusString()

# One transaction: one undo puts the point and the solid back.
doc.undo()
doc.recompute()
assert abs(skin.Shape.Volume - before) < 1e-6, (before, skin.Shape.Volume)

# The hull edge and the face are handles on the same row: their parts carry
# `Edge<a>-<b>` and `Face<n>`, and the shell applies their verbs the same way.
edge_names = [row["parts"][part] for part in row["segment_parts"]]
assert any(name.startswith("Edge") for name in edge_names), row["segment_parts"]
face_names = [name for name in row["parts"] if name.startswith("Face")]
assert len(face_names) == 6, face_names

volume = skin.Shape.Volume
reply = json.loads(
    ferrocad_shell.interaction(
        "Cage", "cage_edge", "slide", "Edge0-1", json.dumps([0.0, 0.0, 5.0])
    )
)
assert reply is not None and reply["ok"], reply
points = len(cage.CagePoints)
faces = len(cage.CageFaces) // 4
reply = json.loads(
    ferrocad_shell.interaction(
        "Cage", "cage_face", "extrude", "Face1", json.dumps([10.0, 10.0, 30.0])
    )
)
assert reply is not None and reply["ok"], reply
assert len(cage.CagePoints) == points + 4, len(cage.CagePoints)
assert len(cage.CageFaces) // 4 == faces + 4, len(cage.CageFaces)
assert skin.Shape.Volume > volume, (volume, skin.Shape.Volume)
assert skin.Shape.isValid(), skin.getStatusString()

# Each drag is one transaction.
doc.undo()
doc.recompute()
assert len(cage.CagePoints) == points, len(cage.CagePoints)
doc.undo()
doc.recompute()
assert abs(skin.Shape.Volume - before) < 1e-6, (before, skin.Shape.Volume)
print("grip ok", round(before, 3), round(volume, 3))
"#,
    );
    assert!(output.contains("grip ok"), "{output}");
}

#[test]
fn the_commands_are_registered_and_run_headless() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    boot();
    evaluate(FRESH_DOCUMENT);
    let output = evaluate(
        r#"
import FreeCAD, FreeCADGui

expected = [
    "Sculpt_MakeCage", "Sculpt_MakeSkin", "Sculpt_NestInBody",
    "Sculpt_LevelUp", "Sculpt_LevelDown", "Sculpt_AttachProxies",
]
registered = FreeCADGui.listCommands()
for name in expected:
    assert name in registered, name
assert "Part_Box" in registered, "the Parametric command set did not arrive"

# The create -> skin -> nest flow, with one undo step per command.
#
# `Mesh: Create Cage` arms the **placement tool** (the box tool's gesture committing
# as `cage`); the tool's commit is what creates the object, and a script delivers it
# through the same `FerroCAD.interaction` hook the viewport uses. The numbers are the
# tool's defaults: W/L/H, the corner, then the placement frame's u/v/n.
import FerroCAD


def place_cage(document):
    armed = FreeCADGui.runCommand("Sculpt_MakeCage")
    assert armed.get("tool") == "cage", armed
    result = FerroCAD.interaction(
        None, "cage", "create", "",
        [40.0, 30.0, 20.0, 0.0, 0.0, 0.0,
         1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
    )
    assert result["ok"], result
    return document.getObject(result["feature"])


doc = FreeCAD.newDocument("SculptEdition")
cage = place_cage(doc)
assert cage is not None, [o.Name for o in doc.Objects]
assert cage.Mesh.CountFacets > 0, cage.Mesh.CountFacets
points = cage.CagePoints
xs = [p.x for p in points]
ys = [p.y for p in points]
zs = [p.z for p in points]
assert (min(xs), max(xs)) == (0.0, 40.0), (min(xs), max(xs))
assert (min(ys), max(ys)) == (0.0, 30.0), (min(ys), max(ys))
assert (min(zs), max(zs)) == (0.0, 20.0), (min(zs), max(zs))

skinned = FreeCADGui.runCommand("Sculpt_MakeSkin")
skin = doc.getObject(skinned["object"])
assert skin.isValid(), skin.getStatusString()

nested = FreeCADGui.runCommand("Sculpt_NestInBody")
body = doc.getObject(nested["body"])
assert nested["roles"] == ["support", "base"], nested["roles"]
assert body.Shape.ShapeType == "Solid", body.Shape.ShapeType
assert body.Shape.isValid(), body.getStatusString()

# Undo is the document's: every command is one transaction, so one undo removes
# the nesting and the body it created.
doc.undo()
doc.recompute()
assert doc.getObject("SculptBody") is None, [o.Name for o in doc.Objects]
assert doc.getObject("Skin") is not None, "the earlier commands stay undone-in"

# Levels and the attach command on their own document.
doc = FreeCAD.newDocument("SculptEdition2")
cage = place_cage(doc)
before = int(cage.Levels)
up = FreeCADGui.runCommand("Sculpt_LevelUp")
assert int(cage.Levels) == before + 1, (before, cage.Levels, up)
down = FreeCADGui.runCommand("Sculpt_LevelDown")
assert int(cage.Levels) == before, (before, cage.Levels, down)

attached = FreeCADGui.runCommand("Sculpt_AttachProxies")
assert attached["objects"] == [], attached
print("commands ok", len(expected))
"#,
    );
    assert!(output.contains("commands ok 6"), "{output}");
}
