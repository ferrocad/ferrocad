# Sculpt

A quad cage in, an editable solid out, nested in a `PartDesign::Body`.

```python
import FreeCAD, PartDesign, Sculpt

doc = FreeCAD.newDocument("SculptDemo")
points, faces = Sculpt.box_cage(40, 30, 20)

cage = Sculpt.makeCage(doc, "Cage", points, faces, levels=2)   # mesh preview
skin = Sculpt.makeSkin(doc, "Skin", cage)                      # B-rep solid

body = doc.addObject("PartDesign::Body", "Body")
Sculpt.nest(body, cage, skin)      # -> ["support", "base"]
doc.recompute()
```

## The objects

| Object | Type | What it holds |
| --- | --- | --- |
| `cage` | `Mesh::FeaturePython` | `CagePoints` + `CageFaces` (four indices per quad), `Levels`; the Catmull-Clark preview is its `Mesh` |
| `skin` | `Part::FeaturePython` | `Cage` link, `Levels` (`0` follows the cage), `Tolerance`; the sewn patch solid is its `Shape` |

Editing `cage.CagePoints` re-runs both objects on the next `doc.recompute()`: the
preview rebuilds as a mesh and the solid is re-sewn.

In a body the cage is a **support** member (it is not the body's shape) and the
skin becomes the **BaseFeature**. A later PartDesign feature takes the `Tip`.

## Dragging a control point

Select the cage (any pick on it is enough) and drag one of the square markers: the point
moves in the plane facing the camera, the preview mesh and the skin rebuild in the same
recompute, and one undo puts both back. The marker's value is also in the numeric row as
X/Y/Z, so a coordinate can be typed instead of dragged.

The markers are the cage's **control points** (not vertices of the solid — the
subdivision moves those). The app script publishes them to the viewport and applies the
commit; see `Sculpt.display` and `Sculpt.interaction`.

## The knobs

- `Levels` — Catmull-Clark refinements. Each level moves the surface toward the
  limit surface and quadruples the patch count; 2 is a good editing default and
  3 is close to converged on a box cage.
- `Tolerance` — the sewing tolerance of the patch shell (mm).

## The commands

The edition (`ferrocad_sculpt`) registers seven commands, grouped under `Sculpt`:

| Command | What it does |
| --- | --- |
| `Sculpt_MakeCage` | arm the cage placement tool: `W`/`L`/`H`, click the corner, `Enter` creates it |
| `Sculpt_EditCage` | the cage mode: arm the grip and edit `Levels` / `Fullness` in a docked form above the pill bar |
| `Sculpt_MakeSkin` | sew the selected cage (or the document's only one) into a solid |
| `Sculpt_NestInBody` | nest the selected skin and its cage, or all of them, in a body |
| `Sculpt_LevelUp` / `Sculpt_LevelDown` | one refinement step, 0…4 |
| `Sculpt_AttachProxies` | re-attach the proxies after a `.FCStd` load |

Each is one transaction, so one undo reverses it. A host that only wants the
commands can `import Sculpt.commands; Sculpt.commands.register()`; registration is
idempotent.

## Faces and persistence

`CageFaces` is a flat integer list, four indices per face, and any polygon is
accepted (a refinement always returns quads). An open cage previews fine but the
skin refuses to build a solid from it — the object reports
`Invalid: … the cage is not closed`.

A document saved as `.ferrocad` restores both proxies. A `.FCStd` keeps the
properties and the shapes but not the Python proxy, so call
`Sculpt.attach(doc)` after opening one; it returns the names it re-attached.

The design note is
[`docs/developer/workbenches/sculpt.md`](../../docs/developer/workbenches/sculpt.md).
