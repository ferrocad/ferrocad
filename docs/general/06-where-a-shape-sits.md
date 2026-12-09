# Chapter 6: Where a shape sits

The first five chapters described what a shape *is*: analytic surfaces stitched into a
B-Rep, rebuilt from a recipe, with names carried through the rebuild. This chapter is
about the other half of "where is it?" — because a shape is never stored at a place. It
is stored **plus a placement**, and the difference between those two views explains a
surprising number of bugs.

### 6.1 A stamp and a page

Think of a rubber stamp and the page it marks. The stamp's shape is fixed; where you
press it, and how you turn it, is a separate decision. Press it twice in two corners and
you have two marks of the same shape, not two different shapes that happen to look
alike.

If you have ever written SVG, you have met both halves of this idea:

```svg
<!-- the same path, placed twice -->
<use href="#square" transform="translate(50,0) rotate(30)"/>
<!-- or the same result with every point rewritten -->
<path d="M50,0 L67.3,10 L57.3,27.3 L40,17.3 Z"/>
```

`transform` and the rewritten `d` describe the same square. One keeps the shape and puts
the placement beside it; the other folds the placement into the coordinates. Both are
correct, and both have consequences.

### 6.2 Two sets of coordinates

Build a 20 mm square at the origin. A point 5 mm in from two of its sides sits at
`(5, 5)`. Now move the square 50 mm along x and turn it 30° about its corner.

![A 20 mm square with a point at (5, 5) in its own frame; the same square after a placement that moves it 50 mm and turns it 30°, with the same point now at about (51.8, 4.3) in the document frame](images/placement-frames.svg)

*The point is `(5, 5)` in the square's own frame and about `(51.8, 4.3)` in the document
frame. Neither number is wrong: they answer the same question in two different frames.
The numbers are illustrative; the placement is a translation plus a rotation.*

That is the whole idea. The **body frame** (also called the local frame) is the one the
shape was built in. The **document frame** (the world) is the one the window draws in.
The **placement** is the bridge:

```text
document position = placement applied to body coordinates
```

A placement is *rigid*: it can move and turn, but it cannot stretch, squash or mirror.
Distances, angles, areas and volumes are unchanged, which is why moving a body never
changes its size.

### 6.3 What a placement contains

Two things:

- a **base point** — the body's origin, where its coordinates are `(0, 0, 0)`;
- an **orientation** — how the body's three axes are turned relative to the document's.

A rotation turns the body about that base point (and, if you pick a pivot, about the
pivot instead). Two moves compose: the second is applied to the result of the first, so
the order matters. Rotating a body and then moving it is a different placement from
moving it and then rotating it, and that is why each gesture in the window is its own
undo step: undo has to put back the placement it replaced, not some average of the two.

### 6.4 Why the distinction matters

**Moving does not rebuild.** A move writes the placement; the shape, its faces and its
edges are untouched. Chapter 3 explained why that is good news for naming: the names are
lineage, not coordinates, so an edge you selected before the move is still that edge
afterwards.

**Operations need one frame.** Any operation that combines two shapes — a fuse, a cut, a
fillet — has to compare them in a single frame. If one input is placed and the other is
not, the operation still runs, but the shapes miss each other. A cutter built at the
body's *original* origin, handed to an operation that reads document coordinates, lands
50 mm away from the body: a fuse adds a detached cube and a cut removes nothing at all.
This is a real failure, not a thought experiment — the hosted `Add`/`Cut` had exactly
this bug the first time it met a moved body.

**Parameters and pictures use different frames.** A sketch dimension, a fillet radius,
the "5 mm" you type for a push/pull: these live in the body's or the sketch's frame. The
pixels on screen, the grid, and the coordinates you read in the status line live in the
document frame. The same number can name two different places, and the window has to be
explicit about which one a field means.

### 6.5 Frames inside frames

Real models nest them:

- the **body frame** — the solid's origin and axes;
- the **sketch or plane frame** — the workplane a sketch was drawn on, with its own
  origin and its two in-plane axes;
- the **document frame** — the world grid.

Each level has a placement relative to the one above, exactly like nested SVG groups:
a sketch point becomes document coordinates by composing the sketch's placement with the
body's. This is why a sketch drawn "at `(5, 5)`" can end up almost anywhere: those five
millimetres are measured along the *sketch plane's* axes, not the document's.

When a field takes a coordinate, the honest answer to "five from where?" is "from the
frame the field names". The window offers that choice for moves (`WLD` for the world,
`LOC` for the body's own orientation, `WP` for the active workplane), and a sketch's
fields are always in the sketch's frame because that is the only frame the sketch knows.

### 6.6 What FerroCAD does with this

There are two ways to store the pair, and the difference is only where the transform
lives:

- **Store the shape local and keep the placement beside it.** Every reader applies the
  placement — this is what FreeCAD's `Part` does with `Part::Feature.Shape` and
  `Placement`, and what the `transform` attribute does in SVG.
- **Store the shape already placed and keep the placement as a record.** Every reader
  gets document coordinates directly; a move re-bakes the shape (or rebuilds it, for a
  computed object). This is what FerroCAD does today.

The outcomes agree for operations — both end up comparing document-space geometry — but
the two models differ in what a script sees. In FerroCAD, `obj.Shape.BoundBox` is the box
*where the body sits*, and `obj.Placement` is the recorded move; in FreeCAD the shape is
local and the placement does the moving. The important part for this chapter is the rule
either model needs: **build an input in the frame the consumer reads**, and never mix a
local tool with a placed body.

FreeCAD's own history shows why this has to be spelled out. `Part` booleans have always
resolved their operands with their placements; a `PartDesign` boolean used to treat a tool
body as if it stood at the active body's origin, and a later release changed that — keeping
the old rule behind a compatibility switch so documents made with the old meaning did not
move. A script is the same kind of reader: in FreeCAD a body's `Shape` is local, in
FerroCAD it is already placed. The number is the same; the frame is the question.

The developer note [Local geometry and placed geometry](../developer/architecture/placement-model.md)
has the storage details and the invariants; the user guide's [Placement](../user/explanation/placement.md)
page covers the same idea from the window's side.

### 6.7 A checklist

- **"Where is it?"** — name the frame first; the number alone does not answer it.
- **Moving is not editing.** A move changes the placement; the shape, its dimensions and
  its names stay put.
- **Combining shapes** — put both inputs in the same frame, and say which one that is.
- **A direction change is not a placement.** A placement is rigid; turning a cut "the
  other way" is a sign or a new axis, never a mirror.
- **Nested frames compose.** Sketch → body → document, each with its own placement.

### 6.8 Summary

- A shape and its placement are separate: the shape is what, the placement is where.
- The body frame and the document frame describe the same solid; the placement maps one
  to the other, and it is rigid.
- Operations must agree on a frame, which is the practical rule that follows.
- FerroCAD stores placed shapes and records the move; the same idea, read from the code's
  side, is the placement model note.
