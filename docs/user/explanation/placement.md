# Placement: where a body sits

Every body has a **placement** — a position and an orientation — and moving or rotating a
body changes the placement, not the shape.

This page explains the two frames involved, where the placement shows up in the window, and
what that means when you edit the body afterwards.

## Two frames, one body

A body is modelled in its **own frame**: the coordinates its shape was built in, usually
with the origin at a corner of the base geometry. The document draws it in the **document
frame** (the world grid). The placement is what carries one to the other:

```text
document position = placement applied to the body's own coordinates
```

A 20 mm box built at the origin occupies `0..20` on each axis in its own frame. Move that
body 50 mm along X and it occupies `50..70` in the document frame — same box, same
dimensions, different numbers. Nothing was re-modelled; the placement changed.

This is why a move never alters a body's volume, area or dimensions, and why the faces and
edges you selected before the move are still the same faces and edges afterwards.

## What Move and Rotate change

- **Move** writes the placement's position. **Rotate** (the same `1` hand, switched to the
  rings) changes its orientation. Both are one undo step, and undoing the step puts the body
  back where it was.
- The transform triad sits at the placement's **base point** — the body's origin, not its
  centre of mass. That is why the arrows often start at a corner.
- The coordinate row above the loadout reads the translation in the frame you choose:
  `WLD` is the world grid, `LOC` is the body's own committed orientation, `WP` is the
  active workplane. `ΔX`/`ΔY`/`ΔZ` are offsets by default; `=` or the `Δ` switch shows
  absolute document coordinates. See [Move](ui-move.md) for the row in
  detail, and [Rotate](ui-rotate.md) for the rings.

A rotation is around the body's **base point** (and, with the pivot tool, around another
point you pick). Rotating a body whose corner is at the origin and then moving it is a
different result from moving it and then rotating about the document origin — the order is
part of the edit, which is why each drag is its own undo step.

## Where you see the placement

- **The triad** is drawn at the body's origin; its arrows are the body's axes.
- **The property list** shows a `Placement` row for the body, reading its base point as
  `(x, y, z)`. The docked editor does not edit that value — moving is the Move/Rotate
  hands' job — but the row is what a script reads and writes.
- **The `LOC` coordinate row** reads numbers in the body's own frame, so the same point can
  have one set of coordinates in `WLD` and another in `LOC`.
- **Undo** stores the placement with the shape, so one step takes both back.

## A worked example

Start with a 20 mm box whose corner is at the document origin.

1. **Move by `(50, 0, 0)`.** The corner is now at `(50, 0, 0)`. A point that was at
   `(5, 5, 20)` in the body — 5 mm in from two sides, on the top face — is now at
   `(55, 5, 20)` in the document.
2. **Rotate 90° about the body's Z.** The body keeps its base point and turns; that same
   point is now at `(45, 5, 20)`, because its offset `(5, 5)` from the base point became
   `(−5, 5)`.
3. **Read it back.** In `LOC` the point is still `(5, 5, 20)`: the body did not change. In
   `WLD` it is `(45, 5, 20)`: that is where it sits.

Now pick the top face and push/pull it 5 mm. The operation happens on the face where the
body is, along the face's own outward direction — not back at the body's original position.
The same holds for a box placed on a face with `⊕ Add` / `⊖ Cut`: it fuses or pockets the
body where the preview shows it, even on a body that has been moved or rotated. (Before
this was fixed, a moved body could fuse a detached box or cut nothing at all.)

## If you script it

```python
body.Placement          # position and rotation
body.Placement.Base     # the base point, in the document
body.Shape.BoundBox     # the body's box, in the document
```

Assigning `Placement` moves the body (a script lets the document recompute; the window does
it for you). Assigning `Shape` replaces the geometry instead. The shape reads back **where
the body sits**, in the same numbers the viewport draws — so `Shape.BoundBox` follows a
move, and `Shape.Placement` reports the recorded datum beside it.

## See also

- [Move](ui-move.md) — the triad, the coordinate row, offsets vs coordinates.
- [Rotate](ui-rotate.md) — the rings and the pivot.
- [Documents and properties](../how-to/documents-and-properties.md) — the property list.
- [Local geometry and placed geometry](../../developer/architecture/placement-model.md) —
  the same idea from the code's side: where the transform lives, and why every operation
  has to agree on one frame.
