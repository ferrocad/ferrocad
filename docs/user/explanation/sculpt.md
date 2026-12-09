# Sculpt: a cage, a skin and a body

**Sculpt** is a bundle, not a second kernel. It models a free-form body with three
ordinary document objects.

| Object | Type | What it is | Body role |
| --- | --- | --- | --- |
| **cage** | `Mesh::FeaturePython` | a control hull (`CagePoints`, `CageFaces`) and its subdivision preview | **support** |
| **skin** | `Part::FeaturePython` | the sewn patch solid built from the cage | **base** (`BaseFeature`) |
| **body** | `PartDesign::Body` | the container the later features build in | — |

The cage is a support, not the body's shape. `Mesh::FeaturePython` declares that
capability, so the cage can sit in the body group without taking the one base slot; the
skin is the B-rep the body builds on. The rules are in
[Part shape edits](../../developer/workbenches/part-shape-edits.md)
("`PartDesign::Body` membership is declared, not listed").

![The Sculpt edition at startup: the title bar names the edition, the viewport shows the cage and its skin, and the action bar carries Mesh: Create Cage.](../images/sculpt-edition-window.png)

## In the window

The title bar's **`Ferro: Sculpt`** label names the edition. On the desktop it is a
label — one binary boots one edition. In the browser the same spot is a menu
(`Ferro: Sculpt ▾`) with the editions the page can boot; choosing another reloads the
page with `?edition=…`, so the document and the interpreter are replaced together
rather than half-switched.

The edition opens on the canonical `Sample` with three objects beside the base sample:

| Object | In the tree | In the viewport |
| --- | --- | --- |
| `SculptCage` | `Mesh::FeaturePython` | the wireframe control hull at x = 40 (a 30 mm box at level 2) |
| `SculptSkin` | `Part::FeaturePython` | the subdivision preview drawn as the surface, and the sewn solid |
| `SculptBody` | `PartDesign::Body` | the container that adopts the skin as its base |

The model inspector (Dev Tools, `Ctrl+Shift+D`) lists the three; the property editor
shows the cage's `Levels`, `Fullness`, `CagePoints` and `CageFaces`. The action bar's
**`Mesh: Create Cage`** pill runs `Sculpt_MakeCage`, and its caret lists
**`Mesh: Edit Cage`** beside it; the command palette (`Ctrl+K`) has the other six
commands. Equip **Push/Pull** (`2`) and pick the cage and the grip
arms: a handle sits on every control point, every hull-edge midpoint and every face
centroid.

![Adding a cage with the Mesh: Create Cage pill](../images/ui-cage-add.gif)

In the browser the same edition is `?edition=sculpt`. It builds the patch shell
through the shared `Part` classes over the geometry doorway (the WIT kernel), so the
cage, skin and body are the same objects the desktop tree shows.

### From an empty document

The sample is a shortcut, not a requirement. An empty document (`New`, or `--open` on a
saved document with no objects) gives an empty viewport, and the pill builds the first
cage in it:

![An empty document, then Mesh: Create Cage, then Fit brings the cage into view](../images/ui-cage-place.gif)

`Mesh: Create Cage` adds a 40 × 30 × 20 mm box cage at the **origin**, with its level-2
preview. An empty document has no sample for the camera to have been framed on, so the
view is still at the startup scale and the cage is larger than it: **Fit** (beside the
navigation cube's Home) frames the stage, exactly as `App_Fit` does from the palette.

The same pill's caret lists `Mesh: Edit Cage`; the command palette has both. Push/Pull
(`2`) then picks the cage and arms the grip, and a control point drags in the plane that
faces the camera:

![Arming Push/Pull and dragging a control point: the hull follows the drag](../images/ui-cage-points.gif)

`Enter` (or `✓`) applies the point in one transaction — one undo step — and `Esc`
(or `✗`) puts the handle back. The surface follows on the commit, so a drag is a preview
of the hull, not of the subdivided skin.

**`Mesh: Edit Cage`** edits the cage as a whole. Its floating form carries the two numbers
the subdivision solver reads, and the preview surface follows them when the form is
applied:

![Setting the cage's Fullness to 0.3 in the Edit Cage form](../images/ui-cage-fullness.gif)

`Fullness` is the cage's pull on its control vertices. At `0` the surface is plain
Catmull-Clark, which shrinks inside the cage; raising it blends every control vertex back
toward its cage point, so the corners stay near the hull instead of being rounded away
from it — the same cage reads leaner or fuller without a single point moving. `Levels` is
how many refinement passes the preview and the B-rep get. Both are ordinary document
properties (`Cage.Levels`, `Cage.Fullness`), so the skin, the body and a saved file keep
them.

## The document recipe

```python
import FreeCAD, Sculpt

doc = FreeCAD.newDocument("SculptDemo")
points, faces = Sculpt.box_cage(40, 30, 20)
cage = Sculpt.makeCage(doc, "Cage", points, faces, levels=2)
skin = Sculpt.makeSkin(doc, "Skin", cage)

body = doc.addObject("PartDesign::Body", "Body")
roles = Sculpt.nest(body, cage, skin)   # ["support", "base"]
doc.recompute()
```

`box_cage` is the smallest closed cage and the starting point for a real one;
`makeCage` adds the control points, the faces and the preview; `makeSkin` links the
cage and builds the sewn solid. The skin's `Levels = 0` follows the cage's own
resolution, so the preview and the solid agree; a positive value gives the skin its own.
A cage edit re-runs the skin because the skin holds the cage as an `App::PropertyLink`,
and moving the cage's `Placement` moves both.

The edition's seven commands are the same operations:

| Command | What it does |
| --- | --- |
| `Sculpt_MakeCage` | add a 40 × 30 × 20 box cage with its preview |
| `Sculpt_EditCage` | the cage mode: arm the grip and edit `Levels` / `Fullness` in a floating form |
| `Sculpt_MakeSkin` | sew the selected cage (or the document's only one) into a solid |
| `Sculpt_NestInBody` | nest the selected skin and its cage, or all of them, in a body |
| `Sculpt_LevelUp` / `Sculpt_LevelDown` | one refinement step, levels 0…4 |
| `Sculpt_AttachProxies` | re-attach the proxies after a `.FCStd` load |

## The subdivision

`Sculpt.catmull_clark(points, faces)` is one Catmull-Clark refinement; `Sculpt.subdivide`
repeats it. The boundary rules matter because a cage is open while it is being built:

- a face point is the centroid of its face;
- an interior edge point averages its endpoints and the two adjacent face points; a
  boundary edge point is its midpoint;
- an interior vertex moves to `(F + 2R + (n − 3)P) / n`;
- a boundary vertex with one incident face (the corner of an open patch), or with a
  boundary fan that is not one chain, is a corner and stays put;
- any other boundary vertex uses the `(P_prev + 6P + P_next) / 8` curve rule.

The corner rule is what keeps the rim of an open cage on the original outline instead of
shrinking a single quad to three quarters of itself. An edge used by more than two faces
is treated as a boundary, so a non-manifold cage refines instead of failing.

The output point order is part of the contract because the preview and the patch builder
index it: the original points first (moved), then one point per face in face order, then
one per edge in first-seen order.

`Fullness` is the cage's global shape dial (`0`–`1`, default `0`). After each
refinement, every vertex that already existed is blended back toward its
pre-refinement position by that weight: `0` leaves the Catmull-Clark surface, `1` holds
every control point so the surface passes through the cage. The new face and edge
points are still inserted, so `1` is fuller than the limit but not the cage's own
volume — the quads between the held points still sag. For the box at level 2:

| Fullness | Preview mesh volume | Skin volume |
| --- | --- | --- |
| 0.0 | 8 402.8 | 8 404.6 |
| 0.5 | 11 419.1 | 11 242.0 |
| 1.0 | 14 765.6 | 14 340.1 |

That is the coarse dial. The precise fullness controls are cage construction: edge-loop
spacing (loops close to a corner keep it crisp, wide loops let it round), cage expansion
(drag a point or extrude a face past the target silhouette, because subdivision shrinks
inward), per-edge crease weights, and vertex distribution. This release supports the
point/edge/face drags, the face extrude and the levels; it has no edge-loop insertion or
per-edge crease weights yet (see below).

## The patches, and how close they are

`Sculpt.bicubic_patch(corners)` builds a quad's bilinear patch on a 4 × 4 pole grid. Two
neighbours share their boundary straight line exactly, so the sewn shell has no gaps and
is **G0 by construction**. The smoothness comes from the refinement level, not from the
stitch: this is not a Catmull-Clark limit patch, and the level knob is the accuracy dial.

For the 40 × 30 × 20 box cage:

| Levels | Preview mesh volume | Skin volume | Faces |
| --- | --- | --- | --- |
| 0 (cage) | 24 000 mm³ | — | — |
| 1 | 10 000.0 | 10 250.0 | 24 |
| 2 | 8 402.8 | 8 404.6 | 96 |
| 3 | 7 993.9 | 7 993.94 | 384 |

The two representations converge on the same limit surface; at level 3 they agree to
0.07 mm³ of 7 994. A level is one undo step, and the preview and the B-rep are rebuilt
together.

`Sculpt.patch_solid` raises `ValueError` when the sewn shell is not closed: an open cage
is a surface, and returning a shell would let a body adopt a shape it cannot use. The
object records the normal proxy failure, `Invalid: proxy.execute failed: the cage is not
closed: …`.

## Editing the cage

The cage has **one grip with three kinds of handle**. The display hook publishes the
subdivision preview as the surface, the control hull as named edges, every control point
as a stage vertex named `Point0`, `Point1`, …, every hull edge as `Edge<a>-<b>`, and every
face as a vertex at its centroid named `Face0`, `Face1`, … A drag never has an axis to
choose: the handle moves in the plane through its press point that faces the camera.

![Dragging a control point: the hull follows the drag, and ✓ applies the skin](../images/ui-cage-edit.gif)

A drag of a **control point** or a **hull edge** redraws the hull live, so the cage is
what moves under the pointer; the **skin** is one document transaction, so its surface
and the body update when the edit is applied. Releasing leaves the new position pending
beside its readout — `✓` (or `Enter`) applies it, `✗` (or `Esc`) puts the handle back.

**`Mesh: Edit Cage`** is the mode around that grip. It selects the cage (or the
document's only one), equips Push/Pull, and opens a small floating **`Levels` /
`Fullness`** form beside the handles. The form edits the cage as a whole; the points,
edges and faces stay draggable, so whole-cage and per-point edits are one mode. `Apply`
writes both properties in one transaction, and the grip stays armed afterwards.

| Drag | What it does | Typed twin |
| --- | --- | --- |
| a **control point** | moves that point; commit `cage_point` / `move`, world `[x, y, z]` | X / Y / Z |
| a **hull edge** (its midpoint) | slides both endpoints by one delta, so the edge keeps its shape; commit `cage_edge` / `slide`, world `[dx, dy, dz]` | ΔX / ΔY / ΔZ |
| a **face** (its centroid) | extrudes the face along its normal: the corner loop is duplicated, the original face becomes the new loop and four side quads join them; commit `cage_face` / `extrude` | X / Y / Z |

`python/Sculpt/interaction.py` applies each commit in **one named transaction**. A point
move and an edge delta are inverted through the cage's placement (only the rotation for a
delta — it is a direction, not a position); a face extrude projects the centroid move onto
the face normal and rewrites `CagePoints`/`CageFaces` together. The skin is ordered after
the cage by its link, so the preview and the sewn solid follow in the same recompute and
one drag is one undo step.

A control point has no `VertexN` name: it is not on the resulting shape, because the
subdivision moves it. The published `PointN` part is what gives the drag a stable name
across a rebuild. The grip arms from a selection on the cage's item that publishes a
`Point*` part — a face pick is enough.

## Persistence

Native `.ferrocad` documents keep each proxy by module and class name, so reopening one
rebuilds the cage and the skin through `onDocumentRestored`.

A `.FCStd` keeps the properties and the shapes but not the proxy: upstream stores a binary
Python object there, which FerroCAD reports rather than writing an incompatible payload.
`Sculpt.attach(document)` installs the proxies on the objects that need them — the same
call an add-on makes after opening its own file — and returns the names it re-attached.

## What it does not do

- **No GUI beyond the seven `Sculpt_*` commands**, and no workbench switcher entry: the
  shell's Search palette is the surface that lists them.
- **No limit-surface patches** (G1/G2 continuity), no n-gon output (any polygon is accepted
  as input and comes back as quads), and no vendored `Curves`/`SubD` add-ons.
- **No edge-loop insertion or per-edge crease weights.** Those are the construction-level
  fullness controls; the cage is edited by dragging points/edges, extruding faces and
  the one global `Fullness` weight.
- **No general surface modeler.** It is a cage → subdivision → sewn solid workflow, not a
  replacement for the Surface workbench.

## Where the detail lives

- [The Sculpt bundle](../../developer/workbenches/sculpt.md) is the stable design note:
  the body roles, the subdivision rules, the patch construction and the measurements.
- [Surface and free-form modelling](../../project/ideation/surface-and-freeform-modelling.md)
  is the argument for a bundle rather than a native workbench.
- [Edition publishing](../../developer/architecture/edition-publishing.md) and
  [Distribution](../../developer/architecture/distribution.md) cover the `ferrocad_sculpt`
  binary and the `--edition sculpt` payload.

## Evidence

`tests/test_sculpt_workflow.py` has **39** cases over the rules, the objects, the solid,
the body, the display row, the three interaction verbs, the edit-cage command and
persistence.
`crates/ferrocad_sculpt` adds **13** unit tests for the grip and **3** composition tests
that boot the edition's script through the host. `cargo xtask editions --check` is green over **14 editions**,
with `ferrocad_sculpt` at 34 crates.
