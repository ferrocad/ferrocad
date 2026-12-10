//! The questions the shell cannot answer: the range the Part kernel completes, and the
//! value an operation the user re-opened already holds.
//!
//! The host proves a floor from the stage and nothing more — half a body's extent is *not*
//! a ceiling, because a single edge of a cube takes a fillet larger than that. The
//! edition's probe bisects a real `Shape.makeFillet` instead, so the row shows the radius
//! that stops working. It also reads the kernel's lineage: a cap face names the face it
//! grew from and a fillet's round names the edge, which is how a second gesture edits the
//! feature instead of stacking another one. These drive the probe through the facade
//! exactly as the shell does. They need OCCT.

use std::sync::{Mutex, Once};

use ferrocad_shell_python::python;

/// The tests share one interpreter and one document registry.
static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Register both built-in modules before the interpreter starts.
static BOOT: Once = Once::new();

fn boot() {
    BOOT.call_once(|| {
        ferrocad_combined_py::register_builtins();
        python::configure("ferrocad_parametric", &[], &[], false);
    });
    python::bootstrap().expect("boot the edition");
    python::load_sample("parametric").expect("build the parametric sample");
}

/// Run a script on the console surface (the app script's namespace).
fn evaluate(code: &str) -> String {
    let result = python::evaluate(code).expect("the interpreter ran");
    assert!(result.ok, "{code} failed:\n{}", result.output);
    result.output
}

#[test]
fn the_edition_bisects_the_radius_the_kernel_completes() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    boot();

    let output = evaluate(
        r#"
import Part, FerroCAD

class Holder:
    pass

# A 10 mm cube: the ceiling is the radius where makeFillet stops succeeding, which is a
# property of the edge and the faces, not of the body's half-extent.
box = Part.makeBox(10, 10, 10)
holder = Holder()
holder.Shape = box

bounds = FerroCAD.manipulator_probe(holder, 'Edge1', 'dress_up')
assert bounds is not None, 'the edition answers for an edge'
top = bounds['max']
assert bounds['min'] > 0, bounds
assert top is not None and 0 < top < 10, bounds

edge = box.getElement('Edge1')
box.makeFillet(top, [edge])          # the reported ceiling itself must succeed
try:
    box.makeFillet(top * 1.25, [edge])
except Exception:
    pass
else:
    raise AssertionError('the ceiling is not a boundary: %r' % (bounds,))
print(repr(bounds))
"#,
    );
    assert!(output.contains("'max'"), "{output}");
}

/// A fillet that selects **several** edges reports a joint ceiling: the probe trials the
/// whole selection at each radius, so the answer is what the combined feature survives
/// rather than one edge's larger, independent limit.
#[test]
fn the_edition_reports_a_joint_ceiling_for_a_multi_edge_fillet() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    boot();

    let output = evaluate(
        r#"
import FreeCAD, Part, FerroCAD
import ferrocad_parametric as part

# The tests share the bootstrapped Sample document; add uniquely named objects to it
# rather than switching the active document, which the sibling tests rely on.
doc = FreeCAD.ActiveDocument
assert doc is not None, 'the edition bootstrapped a document'

box = part.makeBox(20, 20, 20, name='MultiBase')
names = [name for name in list(box.Shape.mesh()['parts']) if name.startswith('Edge')]
# Two edges that share a vertex: the corner case a joint ceiling is about.
by_vertex = {}
for name in names:
    for vertex in box.Shape.getElement(name).Vertexes:
        point = vertex.Point
        key = (round(point.x, 6), round(point.y, 6), round(point.z, 6))
        by_vertex.setdefault(key, []).append(name)
chosen = next(pair[:2] for pair in by_vertex.values() if len(pair) >= 2)
assert len(chosen) == 2, chosen

applied = part._apply_dress_up(box, 'Fillet', chosen, 2.0, 0.0)
assert applied['ok'], applied
fillet = doc.getObject(applied['feature'])
linked = part._link_sub(fillet)
assert linked is not None and linked[1] == chosen, linked

rounds = part._fillet_rounds(fillet, linked[0], linked[1], fillet.Radius)
assert rounds, 'the fillet has a round'
bounds = FerroCAD.manipulator_probe(fillet, rounds[0], 'dress_up')
assert bounds['values'] == [2.0], bounds
assert bounds['max'] is not None and bounds['max'] > 2.0, bounds

# The answer is the ceiling the whole selection completes, not one edge's.
shape = linked[0].Shape
edges = [shape.getElement(name) for name in linked[1]]
shape.makeFillet(bounds['max'], edges)
try:
    shape.makeFillet(bounds['max'] * 1.25, edges)
except Exception:
    pass
else:
    raise AssertionError('the joint ceiling is not a boundary: %r' % (bounds,))
print('joint')
"#,
    );
    assert!(output.contains("joint"), "{output}");
}

/// A chamfer re-opens with **both** distances. The declared face grip publishes `D1`/`D2`
/// and seeds both, and a commit edits the same feature instead of stacking a new one.
#[test]
fn an_asymmetric_chamfer_reopens_with_both_distances() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    boot();

    let output = evaluate(
        r#"
import FreeCAD, Part, FerroCAD
import ferrocad_parametric as part

# Same shared Sample document as the sibling probe tests.
doc = FreeCAD.ActiveDocument
assert doc is not None, 'the edition bootstrapped a document'

box = part.makeBox(10, 10, 10, name='ChamferBase')
edge = next(name for name in list(box.Shape.mesh()['parts']) if name.startswith('Edge'))
applied = part._apply_dress_up(box, 'Chamfer', [edge], 2.0, 1.0)
assert applied['ok'], applied
chamfer = doc.getObject(applied['feature'])
assert abs(chamfer.Distance - 2.0) < 1e-9 and abs(chamfer.Distance2 - 1.0) < 1e-9

# The band is the new plane the chamfer added over the base. It is *not* found by edge
# identity: a chamfer rebuilds the solid, so none of the result's edges are the base's
# `TopoDS` edges and `isSame` would call every face a band.
bands = part._chamfer_bands(chamfer, box)
assert len(bands) == 1, bands
band = bands[0]
band_edges = list(chamfer.Shape.getElement(band).Edges)
probe = FerroCAD.manipulator_probe(chamfer, band, 'dress_up')
assert probe['mode'] == 'chamfer', probe
assert probe['values'] == [2.0, 1.0], probe

parts = list(chamfer.Shape.mesh()['parts'])
for name in parts:
    if not name.startswith('Edge'):
        continue
    picked = chamfer.Shape.getElement(name)
    on_band = any(picked.isSame(boundary) for boundary in band_edges)
    answer = FerroCAD.manipulator_probe(chamfer, name, 'dress_up')
    if on_band:
        assert answer and answer['values'] == [2.0, 1.0], (name, answer)
    else:
        assert answer is None, ('a plain edge is not the band', name, answer)

specs = FerroCAD.manipulator_specs(chamfer, band)
assert specs and specs[0]['label'] == 'D1', specs
assert specs[0]['value'] == 2.0 and specs[0]['value_v'] == 1.0, specs[0]
assert specs[0]['second_label'] == 'D2', specs[0]

before = len(doc.Objects)
volume = chamfer.Shape.Volume
edited = part._interaction(chamfer, 'dress_up', 'chamfer', band, [3.0, 0.5])
assert edited['ok'], edited
assert abs(chamfer.Distance - 3.0) < 1e-9 and abs(chamfer.Distance2 - 0.5) < 1e-9
assert len(doc.Objects) == before, 'the chamfer was edited, not stacked'
assert abs(chamfer.Shape.Volume - volume) > 1e-6, 'the edit rebuilt the shape'

# A refused in-place edit must leave the feature healthy. The rollback restores the
# inputs, and the recompute clears the kernel's `Invalid` mark; without it the inspector
# reports a healthy body as failed until some later rebuild.
volume = chamfer.Shape.Volume
refused = part._interaction(
    chamfer, 'dress_up', 'chamfer', part._chamfer_bands(chamfer, box)[0], [100.0, 0.5]
)
assert not refused['ok'], refused
assert refused.get('failure'), 'the refusal carries the typed failure'
assert 'Invalid' not in chamfer.State, (chamfer.State, refused)
assert abs(chamfer.Distance - 3.0) < 1e-9 and abs(chamfer.Distance2 - 0.5) < 1e-9
assert abs(chamfer.Shape.Volume - volume) < 1e-6, 'the refused edit wrote nothing'

# Re-read the band from the current shape: the edit rebuilt it, so the old element
# handles no longer name the new topology.
bands = part._chamfer_bands(chamfer, box)
assert len(bands) == 1, bands
band = bands[0]
band_edges = list(chamfer.Shape.getElement(band).Edges)
parts = list(chamfer.Shape.mesh()['parts'])

# A plain edge of the chamfered body is a *new* chamfer over the result: re-opening the
# existing feature there is the regression the `ui-chamfer` figure showed (the handle
# armed on a plain edge but the hidden original band moved).
plain = next(
    name
    for name in parts
    if name.startswith('Edge')
    and not any(
        chamfer.Shape.getElement(name).isSame(boundary) for boundary in band_edges
    )
)
assert FerroCAD.manipulator_probe(chamfer, plain, 'dress_up') is None, plain
before = len(doc.Objects)
stacked = part._interaction(chamfer, 'dress_up', 'chamfer', plain, [1.0, 1.0])
assert stacked['ok'], stacked
assert stacked['feature'] != chamfer.Name, stacked
assert len(doc.Objects) == before + 1, 'a plain edge adds a second chamfer'
print('asymmetric')
"#,
    );
    assert!(output.contains("asymmetric"), "{output}");
}

#[test]
fn an_applied_feature_is_reopened_not_stacked() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    boot();

    // The round face is the one the kernel generated from the filleted edge; the probe
    // seeds the radius and the commit edits the feature instead of building a second one.
    let output = evaluate(
        r#"
import FreeCAD, FerroCAD
import ferrocad_parametric as part

doc = FreeCAD.ActiveDocument
fillet = doc.getObject('Fillet')
fillet.touch()
doc.recompute()

round = None
for name in list(fillet.Shape.mesh()['parts']):
    if not name.startswith('Face'):
        continue
    history = fillet.Shape.getElementHistory(name)
    if history and 'Edge1' in (history[2] or ()):
        round = name
assert round is not None, 'the round face carries the edge it came from'

probe = FerroCAD.manipulator_probe(fillet, round, 'dress_up')
assert probe['values'] == [fillet.Radius], probe
assert probe['max'] is not None and probe['max'] > fillet.Radius, probe

specs = FerroCAD.manipulator_specs(fillet, round)
assert specs, 'a declared handle re-opens a face selection'
assert specs[0]['id'] == 'dress_up' and specs[0]['kind'] == 'axis'
assert specs[0]['value'] == fillet.Radius, specs[0]
assert specs[0]['shape']['positions'], 'the grip has geometry to draw and hit'

before = len(doc.Objects)
assert part._interaction(fillet, 'dress_up', 'fillet', round, [4.0])['ok']
assert fillet.Radius == 4.0, fillet.Radius
assert len(doc.Objects) == before, 'the fillet was edited, not stacked'

# The round's own edges are the same handle. The compiled scrubber arms on an edge, and
# a second fillet on the round's seam is exactly what the kernel refuses.
round_edge = None
for name in list(fillet.Shape.mesh()['parts']):
    if not name.startswith('Edge'):
        continue
    edge = fillet.Shape.getElement(name)
    if any(edge.isSame(boundary) for boundary in fillet.Shape.getElement(round).Edges):
        round_edge = name
        break
assert round_edge is not None, 'the round has boundary edges'
assert FerroCAD.manipulator_probe(fillet, round_edge, 'dress_up')['values'] == [4.0]
count = len(doc.Objects)
assert part._interaction(fillet, 'dress_up', 'fillet', round_edge, [2.5])['ok']
assert fillet.Radius == 2.5, fillet.Radius
assert len(doc.Objects) == count, 'a round edge edits the feature too'

# The round is measured on the feature's *base* shape (its own edge), while a plain edge
# of the filleted body is measured on the body on screen — that is the fillet the user is
# about to add. Getting this wrong silently removed the range for every edge of an
# already-filleted body.
round_shape, round_base_edge = part._fillet_shape_and_edge(fillet, round_edge)
assert round_base_edge == ['Edge1'], round_base_edge
assert round_shape.isSame(fillet.Base[0].Shape), 'the round is measured on its base'
other = next(
    name
    for name in fillet.Shape.mesh()['parts']
    if name.startswith('Edge')
    and not any(
        fillet.Shape.getElement(name).isSame(boundary)
        for boundary in fillet.Shape.getElement(round).Edges
    )
)
other_bounds = FerroCAD.manipulator_probe(fillet, other, 'dress_up')
assert other_bounds is not None, other
assert other_bounds['max'] > 0, other_bounds
assert 'values' not in other_bounds, 'a plain edge is a new fillet, not an edit'
other_shape, other_edge = part._fillet_shape_and_edge(fillet, other)
assert other_edge == [other], other_edge
assert other_shape.isSame(fillet.Shape), 'the plain edge is measured on the body'

# A fillet the kernel refuses must leave the model alone, not empty the viewport: the
# feature would be invalid and its body consumed.
before = len(doc.Objects)
rejected = part._interaction(fillet, 'dress_up', 'fillet', 'Edge1', [50.0])
assert not rejected['ok'], rejected
assert rejected.get('failure'), 'the refusal carries the typed failure'
assert rejected['failure']['class'] == 'Invalid', rejected['failure']
assert len(doc.Objects) == before, 'the rejected feature was rolled back'
assert fillet.Radius == 2.5, 'the existing fillet is untouched'
assert 'Invalid' not in fillet.State, fillet.State

box = part.makeBox(10, 10, 10, name='Reopen')
assert part._push_pull(box, 'Face1', 5.0)['ok']
fuse = doc.getObject('Reopen_Fuse')
caps = [
    name
    for name in list(fuse.Shape.mesh()['parts'])
    if part._is_extrusion_cap(fuse, name, box, 'Face1', 5.0)
]
assert len(caps) == 1, caps
cap = caps[0]
assert FerroCAD.manipulator_probe(fuse, cap, 'push_pull')['values'] == [5.0]

count = len(doc.Objects)
assert part._interaction(fuse, 'push_pull', 'extrude', cap, [7.0])['ok']
assert doc.getObject('Reopen_Extrusion').LengthFwd == 7.0
assert len(doc.Objects) == count, 'the extrusion was edited, not stacked'
assert FerroCAD.manipulator_probe(fuse, cap, 'push_pull')['values'] == [7.0]

# Crossing zero changes the operation: the same extrusion is rebuilt as a cut and the
# old boolean is retired, so the body still has one push/pull feature.
assert part._interaction(fuse, 'push_pull', 'pocket', cap, [-2.0])['ok']
tool = doc.getObject('Reopen_Extrusion')
assert tool.Reversed and tool.LengthFwd == 2.0, (tool.Reversed, tool.LengthFwd)
assert doc.getObject('Reopen_Fuse') is None, 'the fused boolean was retired'
assert doc.getObject('Reopen_Cut') is not None
print('reopened')
"#,
    );
    assert!(output.contains("reopened"), "{output}");
}

#[test]
fn a_push_pull_question_gets_no_kernel_bound() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    boot();

    // A distance is unbounded (an extrusion can go as far as the user likes, and a cut
    // deeper than the body is a solid), so the edition answers "no opinion" rather than
    // inventing a range.
    let output = evaluate(
        r#"
import Part, FerroCAD

class Holder:
    pass

holder = Holder()
holder.Shape = Part.makeBox(10, 10, 10)
assert FerroCAD.manipulator_probe(holder, 'Face1', 'push_pull') is None
print('no bound')
"#,
    );
    assert!(output.contains("no bound"), "{output}");
}
