# Local geometry and placed geometry

Status: explanation (2026-12-09). Companion to
[`transactions.md`](transactions.md), [`lineage-and-naming.md`](lineage-and-naming.md) and
[`property-types.md`](property-types.md).

"Where is that solid?" has two correct answers that are easy to confuse. The same B-Rep can
be described in the frame it was **modelled** in (local geometry) or in the frame the
document draws in (placed geometry), and which one you hold changes what every operation
must do. This note defines both, records which one FerroCAD stores, and lists the rules that
follow.

## 1. Two coordinate systems, one solid

A placement is a rigid transform: a rotation and a translation, written `P`. Applied to
local geometry `g` it gives placed geometry:

```text
world = P · local
local = P⁻¹ · world
```

"Rigid" matters: a placement never changes distances, angles, volumes, areas or topology.
It only changes the numbers that say where the geometry is. A scale or a mirror is **not** a
placement; the first changes volume, the second flips orientation (a reflected B-Rep shell
has reversed face normals). So a placement is the wrong instrument for "this box should grow
the other way": that is a direction, not a position. The hosted `⊖ Cut` therefore keeps the
face's frame and sends a **negative height** (see §5).

The two descriptions are equally valid. The engineering question is not "which is right"
but **where the transform lives**, because that decides who has to apply it.

## 2. Three places a transform can live

| Model | Where the transform lives | Who applies it | An operation receives |
| --- | --- | --- | --- |
| **Attached to the shape** (OCCT, build123d) | A `TopLoc_Location` on `TopoDS_Shape`; a `Location` on a `Shape` | The kernel algorithms compose it internally; the caller may compose more | The shape **with** its location |
| **On the document object** (FreeCAD `Part::Feature`) | A persistent `Placement` property beside a **local** `Shape` | `getShape()` / `getTopoShape(…, Transform)` — every reader | The shape **composed with** the object's placement (document space) |
| **Baked into the geometry** (FerroCAD) | The stored `Shape` is already in document space; `Placement` records the accumulated move | Each object's `execute` places the result it stores; readers get the placed shape | Document-space geometry directly |

OCCT is the useful anchor: its shapes always carry their location, so "local" and "placed"
are a matter of what you look at, not two storage formats. The document layer on top —
FreeCAD's or ours — decides whether the persistent placement is applied on read or folded
into the stored shape.

## 3. Why mixing the two models breaks operations

A boolean, a join or a fillet needs **all inputs in one frame**. Feed it a placed host and a
local tool and the two are offset by the host's placement, usually by exactly the amount
that makes them miss each other.

A worked example, taken from the hosted `⊖ Cut`:

```text
host:  20 mm cube at Placement = (50, 0, 0)   ->  document space x ∈ [50, 70]
click: world (55, 5, 20), 5 mm deep pocket,
       frame u = +X, v = +Y, n = +Z
```

- **Document-space tool** (correct): the tool commits the face corner `(55, 5, 20)` with a
  negative height; the hook moves the corner by `n·h` and builds
  `x ∈ [55, 60], y ∈ [5, 10], z ∈ [15, 20]`. The cut removes exactly that — where the
  preview drew it.
- **Local-space tool** (the bug this note was written for): the tool is built from
  `P^-1 · (55, 5, 20) = (5, 5, 20)`, i.e. `x ∈ [5, 10]`. The host is still stored at
  `x ∈ [50, 70]`, so a *fuse* adds a detached cube at `x ∈ [5, 10]` and a *cut* removes
  nothing at all. Every identity-placed sample hid it.

The rule that falls out: **build an input in the space the consumer reads.** In FerroCAD
the consumer reads *stored* shapes, and stored shapes are document-space, so tools are built
in document space and no host placement is copied onto the result.

## 4. The FerroCAD model

The document half stores every shape in document coordinates and keeps `Placement` as the
record of the move that produced it:

1. **A stored `Shape` is document-space.** `ShapeProperty` (`crates/ferrocad_part/src/shape_property.rs`)
   keeps the geometry and the accumulated placement together
   (`shape == placement · base`), and both are serialised, so a reopened document needs no
   transform to draw.
2. **`execute` applies the object's own `Placement`.** Primitives place the box they build
   (`BoxPrimitive`), dress-ups place the kernel result (`dress_up::placed`), and booleans and
   compounds place the fold (`containers.rs`). A move is therefore a write to `Placement`
   followed by a recompute; the geometry follows.
3. **A feature reads its inputs' stored shapes.** `linked_shape()`, `Base`/`Tool` links and
   `Part::Extrusion`'s named sub-shape all resolve to document-space geometry — no
   `getShape()` step is needed, which is why the local-frame conversion was wrong.
4. **Idempotence comes from rebuilding, not from transforming.** A computed object rebuilds
   from its inputs each recompute and applies `Placement` once; it never transforms its
   previous output. A `Part::Feature` holds an *assigned* shape instead, so its placement
   write is incremental: `sync_shape_and_placement` re-bakes the stored shape by
   `p · old⁻¹` (see [`transactions.md`](transactions.md)).
5. **The display is a separate transform.** The viewport tessellates the stored (placed)
   shape and hands the stage a **rigid delta** (`ShapeProperty::tessellate_rigid`), so a
   move patches instance matrices instead of re-emitting 1.24 M vertices.
6. **Locality is recovered on demand.** A manipulator or a face frame is a *local* view of
   placed geometry: `_face_frame` reads the placed mesh and reports the face's own axes.
   Code that genuinely needs the object's frame inverts the placement deliberately and says
   why.

`obj.Shape.Placement` reports the recorded datum (1), not a transform waiting to be applied
again. That is the one place our Python surface differs from upstream, where `obj.Shape` is
local — tracked in [#90](https://github.com/ferrocad/ferrocad/issues/90).

### Reading the two numbers

```python
# A moved Part::Feature, or any computed Part object after a move + recompute
obj.Shape.BoundBox      # document space: already placed
obj.Placement.Base      # the datum recorded beside it
obj.Placement.inverse() # local = inverse · world, when you need the object's frame
```

`BoundBox` and `Placement.Base` agree only when the move's datum is the bounding box's base
corner; treat that as a coincidence, never as an invariant.

## 5. Consequences in the code

- **A tool for a boolean is authored in document space.** `_local_box` builds
  `Part.makeBox(…)` transformed by the world frame `(origin, u, v, n)`; `_hosted_box` does
  not convert through the host's placement and does not copy the host's `Placement` onto the
  result.
- **Direction changes use a sign, not a reflected frame.** A `⊖ Cut` grows along `−n` by
  committing a **negative height**; the footprint and the frame stay the face's. Flipping
  `u` and `n` to keep the frame right-handed would mirror the footprint across the anchor
  (and a reflected tool would invert its shell).
- **Moving composes.** `Placement = delta · Placement`, then recompute — the same shape as
  the generic `transform`/`apply` commit. Never re-apply a placed shape's own placement to
  it: the property is the record of the bake, so the operation is not idempotent. A computed
  object gets its move from a **rebuild** (operands first, then this object's placement),
  which is why moving a boolean is a kernel recompute, not a matrix write.
- **A moved boolean result moves.** The fold places what it stores, so a drag on a
  `Part::Fuse` is not silently inert; before that fix, primitives, dress-ups and compounds
  moved and booleans did not.

## 6. Why not store local, like FreeCAD?

| | Local shape + `Placement` applied on read | Placed shape + `Placement` as a record |
| --- | --- | --- |
| Moving an object | O(1): write the property, draw with a new matrix | re-bake, or a full rebuild for a computed object (a boolean re-runs the kernel) |
| Bounding box / mass / picking | compose the placement on every query | read the shape directly |
| Topology names | independent of the move: names are a lineage map, not coordinates | independent of the move, for the same reason |
| Serialisation | local BREP + placement (compact) | placed BREP + placement (redundant, but self-describing) |
| Instancing (arrays, links) | one shape, many placements | one geometry per instance |
| Upstream compatibility | `obj.Shape` is local, like `Part::Feature` | `obj.Shape` is placed (our difference) |

Baking is a *document-layer* choice, not an OCCT one: OCCT already carries a location on the
shape. It buys cheap read-heavy queries (the viewport's per-frame path) at the cost of
re-baking on every edit and of a Python surface that differs from upstream. Local storage
buys placement-as-a-first-class-property and instancing, at the cost of a transform on every
read. Both are defensible; the mistake is mixing them without saying which one a call site
assumes.

## 7. If the model ever changes, version it

FreeCAD's own history is the cautionary example. `Part::Fuse`/`Cut`/`Common` have always
resolved their operands through the objects' placements, so that contract has never moved.
`PartDesign::Boolean` did change: a tool body used to be treated as if it sat at the active
Body's local origin, later releases respect the tool's placement, and the old behaviour
survives behind a compatibility switch (`UseLegacyBodyPlacement`, as the comparison in
[#90](https://github.com/ferrocad/ferrocad/issues/90) reports it) so existing documents do
not move.

The rule for us: **a change to where the transform lives is a document-format change, not a
refactor.** Ship it with

- a per-document or per-feature legacy mode, evaluated rather than guessed from a file's
  date;
- a migration for older files, or a refusal with an actionable message;
- a deprecation window during which both views are tested;
- a round-trip test proving an old document recomputes to the same volume and bounds.

The boolean *outcome* is already upstream-compatible (document coordinates). What is not
yet decided is the storage side: we store placed shapes, FreeCAD stores local ones
([#90](https://github.com/ferrocad/ferrocad/issues/90)).

## 8. Where to look

| Concern | Where |
| --- | --- |
| The placed shape + recorded placement | `crates/ferrocad_part/src/shape_property.rs` |
| Re-baking a `Placement` write | `sync_shape_and_placement` in `crates/ferrocad_part/src/lib.rs`; [`transactions.md`](transactions.md) |
| Primitives placing their result | `BoxPrimitive::execute`, `crates/ferrocad_part/src/lib.rs` |
| Dress-ups placing the kernel result | `placed()` in `crates/ferrocad_part/src/dress_up.rs` |
| Booleans and compounds placing the fold | `crates/ferrocad_part/src/containers.rs` |
| Reading inputs in document space | `linked_shape()` in `crates/ferrocad_part/src/containers.rs` |
| The display's rigid delta | `ShapeProperty::tessellate_rigid`, `crates/ferrocad_shell_rust/src/lib.rs` |
| The edition's hosted box / push-pull | `_hosted_box`, `_push_pull`, `_local_box` in `python/ferrocad_parametric/__init__.py` |
| Face frames for manipulators | `_face_frame` in `python/ferrocad_parametric/__init__.py` |

Tests that pin the invariants:
`a_boolean_applies_its_own_placement` (`crates/ferrocad_part/src/tests.rs`),
`writing_a_placement_moves_a_part_features_shape`, and
`a_hosted_box_on_a_moved_body_lands_at_the_world_frame`
(`crates/ferrocad_parametric/tests/box_tool_round_trip.rs`).
