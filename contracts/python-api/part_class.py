"""The shared Python `Part` class, run under both engines with one expected output.

`python/_part_shared.py` is installed as `Part._shared` by each harness: CPython on
the desktop imports it from `PYTHON_DIR`, RustPython in the browser gets the same
source embedded. Every value here therefore crosses the one geometry doorway
(`Part.call`, or `Part.dispatch` when a build has it), so a line that matches on both
engines is what keeps the shared class honest. The class returns the facade's own
types (`FreeCAD.Vector`/`Placement`/`BoundBox`) and accepts them back; `tessellate`
stays plain lists by design. Numbers are rounded: the class must be right to the
digits a script prints, not to OCCT's last bit.
"""

import FreeCAD
import Part

shared = Part._shared


def rounded(value):
    """Round a vector's or a sequence's components, folding `-0.0` to `0.0`."""
    try:
        components = (value.x, value.y, value.z)
    except AttributeError:
        components = tuple(value)
    return [round(component, 3) + 0.0 for component in components]


# A box is measured from one cached `massProperties` answer, and its centre is a
# `FreeCAD.Vector` whose components read the measured values.
box = shared.makeBox(60.0, 40.0, 5.0)
center = box.CenterOfMass
print(round(box.Volume, 3), round(box.Area, 3))
print(isinstance(center, FreeCAD.Vector), round(center.x, 3), round(center.y, 3), round(center.z, 3))

# The engineering reads come from the same kernel answers the desktop class uses.
print([round(value, 1) for value in box.StaticMoments])
properties = box.PrincipalProperties
print(
    isinstance(properties["FirstAxisOfInertia"], FreeCAD.Vector),
    len(properties["Moments"]),
    len(properties["RadiusOfGyration"]),
)
print(isinstance(box.MatrixOfInertia, FreeCAD.Matrix))

# The bounds are an upstream `BoundBox`, read through its `XMin`/`XMax`... names.
bounds = box.BoundBox
print(
    isinstance(bounds, FreeCAD.BoundBox),
    [round(getattr(bounds, name), 3) for name in ("XMin", "XMax", "YMin", "YMax", "ZMin", "ZMax")],
)
print(isinstance(box.optimalBoundingBox(), FreeCAD.BoundBox), round(box.optimalBoundingBox().XMax, 3))

# A placement is a `FreeCAD.Placement` whose `Base` is a `FreeCAD.Vector`.
placement = box.Placement
print(isinstance(placement, FreeCAD.Placement), isinstance(placement.Base, FreeCAD.Vector), rounded(placement.Base))

# The topological kind and the wrapped sub-shape lists.
print(box.ShapeType)
print(len(box.Faces), len(box.Edges), len(box.Vertexes), len(box.Solids), len(box.Shells), len(box.Wires))
print(box.isValid(), box.isNull(), all(isinstance(face, shared.Shape) for face in box.Faces))

# Every sub-shape is the topology subclass the handle's `shapeType` names, so
# `isinstance` matches upstream (`Part.Face`, `Part.Edge`, …) with no extra call.
print(
    isinstance(box.Faces[0], shared.Face),
    isinstance(box.Edges[0], shared.Edge),
    isinstance(box.Vertexes[0], shared.Vertex),
    isinstance(box.Solids[0], shared.Solid),
    isinstance(box.Shells[0], shared.Shell),
    isinstance(box.Wires[0], shared.Wire),
)

# A face's surface carries the kind and the frame the kind has: here a plane, so the
# `Axis` normal and `Position` origin come back as `FreeCAD.Vector`s.
face = box.Faces[0]
surface = face.Surface
print(isinstance(surface, shared.Surface), surface.TypeId)
print(
    isinstance(surface.Axis, FreeCAD.Vector),
    isinstance(surface.Position, FreeCAD.Vector),
    isinstance(surface.Location, FreeCAD.Vector),
    rounded(surface.Axis),
    rounded(surface.Position),
)

# A cylinder takes a `FreeCAD.Vector` base; the base is the face's centre, so the
# radius straddles it (the spec's `XMin == 5.0` would need a corner-style base).
cylinder = shared.makeCylinder(10.0, 20.0, base=FreeCAD.Vector(5.0, 0.0, 0.0))
print(
    round(cylinder.Volume, 1),
    round(cylinder.BoundBox.XMin, 3),
    round(cylinder.BoundBox.XMax, 3),
)
lateral = [candidate for candidate in cylinder.Faces if hasattr(candidate.Surface, "Radius")][0]
print(lateral.Surface.TypeId, round(lateral.Surface.Radius, 3), rounded(lateral.Surface.Axis))

# An edge's analytic curve: OCCT reports a box edge as an unbounded line, so the payload
# carries an origin and a direction but no `start`/`end`/`first`/`last`. The members a
# kind does not have are absent, as upstream's per-kind classes have them: `hasattr` says
# so, rather than a `None` a script would have to special-case. The endpoints come from
# `parameterRange` and `value`, and `value`/`tangent` answer `FreeCAD.Vector`s.
edge = box.Edges[0]
curve = edge.Curve
print(isinstance(curve, shared.Curve), curve.TypeId)
print(
    hasattr(curve, "StartPoint"),
    hasattr(curve, "EndPoint"),
    hasattr(curve, "ParameterRange"),
)
edge_range = edge.parameterRange
point = curve.value(edge_range[0])
print(rounded(edge_range))
print(isinstance(point, FreeCAD.Vector), rounded(point), rounded(curve.value(edge_range[1])))
print(isinstance(curve.tangent(edge_range[0]), FreeCAD.Vector), rounded(curve.tangent(edge_range[0])))
print(
    isinstance(edge.valueAt(edge_range[0]), FreeCAD.Vector),
    isinstance(edge.tangentAt(edge_range[0]), FreeCAD.Vector),
    rounded(edge.valueAt(edge_range[0])),
)

# The edge/face-specific reads mirror the native classes' names.
probe_edge = box.Edges[0]
probe_range = probe_edge.parameterRange
print(
    probe_edge.Degenerated,
    abs(probe_edge.getParameterByLength(0.0) - probe_range[0]) < 1e-6,
)
probe_face = box.Faces[0]
print(isinstance(probe_face.valueAt(0.0, 0.0), FreeCAD.Vector))

# A helix is a producer the doorway serves on both engines: one turn rises one pitch.
helix = shared.makeHelix(5.0, 20.0, 2.0)
print(helix.ShapeType, round(helix.BoundBox.ZMax, 1), round(helix.BoundBox.XMax, 1))
# `makeLongHelix` splits the same helix into one edge per whole turn.
long_helix = shared.makeLongHelix(5.0, 20.0, 2.0)
print(
    long_helix.ShapeType,
    len(long_helix.Edges),
    round(long_helix.BoundBox.ZMax, 1),
)
# The thread factory sweeps two profile wires into a solid.
thread = shared.makeThread(1.0, 0.5, 4.0, 2.0)
print(thread.ShapeType, thread.isValid())

# A sphere's seam edge is a bounded arc, so its curve carries `ParameterRange`, a
# `Center`, an `Axis` and both endpoints.
sphere = shared.makeSphere(10.0)
arc = None
for candidate in sphere.Edges:
    candidate_curve = candidate.Curve
    if candidate_curve is not None and hasattr(candidate_curve, "ParameterRange"):
        arc = candidate_curve
        break
print(arc.TypeId, rounded(arc.ParameterRange))
arc_range = arc.ParameterRange
print(
    isinstance(arc.StartPoint, FreeCAD.Vector),
    isinstance(arc.Center, FreeCAD.Vector),
    isinstance(arc.Axis, FreeCAD.Vector),
    rounded(arc.Center),
)
print(rounded(arc.value(arc_range[0])), rounded(arc.tangent(arc_range[0])))

# Transforms take `FreeCAD.Vector`s and answer new handles, leaving the original alone.
moved = box.translate(FreeCAD.Vector(0.0, 0.0, 10.0))
rotated = box.rotate(FreeCAD.Vector(0.0, 0.0, 0.0), FreeCAD.Vector(0.0, 0.0, 1.0), 90.0)
tool = shared.makeCylinder(5.0, 10.0, base=FreeCAD.Vector(30.0, 20.0, -1.0))
cut = box.cut(tool)
print(round(moved.Volume, 1), round(moved.BoundBox.ZMin, 3))
print(round(rotated.Volume, 1), round(rotated.Volume, 3) == round(box.Volume, 3))
# The doorway accumulates the placement, as upstream and the desktop class do, so a
# script that reads `.Placement` after a transform sees the move.
spun = box.rotate(FreeCAD.Vector(10.0, 0.0, 0.0), FreeCAD.Vector(0.0, 0.0, 1.0), 90.0)
print(round(moved.Placement.Base.z, 3))
print(round(spun.Placement.Base.x, 3), round(spun.Placement.Base.y, 3))
print(round(cut.Volume, 1), round(box.Volume, 1) == 12000.0)

# `extrude` sweeps a shape along a vector; a planar face becomes a solid and the
# source face is left alone (a new handle, not an in-place edit).
prism_face = shared.Face([
    shared.makePolygon(
        [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]],
        closed=True,
    )
])
extruded = prism_face.extrude(FreeCAD.Vector(0.0, 0.0, 5.0))
print(extruded.ShapeType, round(extruded.Volume, 1), prism_face.ShapeType)

# `getChildShapes` filters by an avoided ancestor; `nullify` empties a handle.
print(len(box.getChildShapes("Face")), len(box.getChildShapes("Face", "Solid")))
emptied = box.copy()
emptied.nullify()
print(emptied.isNull())

# `findPlane`/`isCoplanar` answer the plane a boundary or face lies in.
plane = prism_face.findPlane()
print(plane is not None, round(abs(plane.Axis.z), 3), prism_face.isCoplanar(prism_face))

# `makeShapeFromMesh` builds triangular faces from points and facets.
from_mesh = shared.makeBox(1.0, 1.0, 1.0)
from_mesh.makeShapeFromMesh(
    ([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]], [[0, 1, 2]]), 1e-6, False
)
print(from_mesh.ShapeType, len(from_mesh.Faces))

# `findSubShapesWithSharedVertex` finds the faces sharing a probe's vertices.
print(len(box.findSubShapesWithSharedVertex(box.Faces[0])))

# A dress-up is a shared method: the doorway helper behind it is the one the
# desktop's native `makeFillet`/`makeChamfer` call, so the class cannot drift.
filleted = box.makeFillet(2.0, box.Edges[:1])
print(round(filleted.Volume, 1) < round(box.Volume, 1), filleted.isValid())
bevelled = box.makeChamfer(2.0, box.Edges[:1])
print(round(bevelled.Volume, 1) < round(box.Volume, 1), bevelled.isValid())

# The display mesh is the documented exception: `(positions, facets)` stays plain lists.
positions, facets = box.tessellate(0.5)
print(
    len(positions),
    len(facets),
    isinstance(positions, list),
    isinstance(facets, list),
    all(len(position) == 3 for position in positions),
    all(len(facet) == 3 for facet in facets),
    max(max(facet) for facet in facets) < len(positions),
)

# Point membership takes a vector, and the gap's nearest points are vectors too.
print(box.isInside(FreeCAD.Vector(30.0, 20.0, 2.5)), box.isInside(FreeCAD.Vector(-1.0, 0.0, 0.0)))
gap = box.distToShape(moved)
print(isinstance(gap["first"], FreeCAD.Vector), isinstance(gap["second"], FreeCAD.Vector), round(gap["distance"], 3))

# Whole-shape copies keep the geometry through every conversion.
print(
    round(box.copy().Volume, 3),
    round(box.cleaned().Volume, 3),
    round(box.removeSplitter().Volume, 3),
    round(box.reversed().Volume, 3),
)

# The `Placement` setter takes a `FreeCAD.Placement`; the read-back base is a vector.
placed = box.copy()
placed.Placement = FreeCAD.Placement(FreeCAD.Vector(0.0, 0.0, 5.0), FreeCAD.Rotation())
print(isinstance(placed.Placement, FreeCAD.Placement), round(placed.Placement.Base.z, 3))

# The other primitives, and the compound/polygon builders, share the same doorway.
print(round(sphere.Volume, 1), round(shared.makeCone(10.0, 0.0, 20.0).Volume, 1))
pair = shared.makeCompound([box, moved])
print(round(pair.Volume, 1), isinstance(pair, shared.Compound))
# Whole-shape edits: remove one compound member, or replace it (`BRepTools_ReShape`).
mixed = shared.makeCompound([box, sphere])
removed_member = mixed.removeShape([sphere])
replaced_member = mixed.replaceShape([(sphere, shared.makeCylinder(2.0, 10.0))])
print(len(removed_member.Solids), len(replaced_member.Solids))
polygon = shared.makePolygon([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]], closed=True)
profile = shared.Face([polygon])
print(polygon.ShapeType, profile.ShapeType, profile.isValid())
# The class constructors build the same topology as the factories.
built_wire = shared.Wire(polygon.Edges)
built_face = shared.Face(built_wire)
print(
    isinstance(polygon, shared.Wire),
    isinstance(built_wire, shared.Wire),
    isinstance(built_face, shared.Face),
    round(built_face.Area, 3),
)

# A face on a standalone surface (`Face(surface, wires)`) and a boundary attached in
# place (`Face.addWire`), the same two constructors the desktop class has.
plane = shared.Plane()
square = shared.makePolygon(
    [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]],
    closed=True,
)
surface_face = shared.Face(plane, [square])
print(surface_face.ShapeType, round(surface_face.Area, 1))
inner = shared.makePolygon(
    [[2.0, 2.0, 0.0], [6.0, 2.0, 0.0], [6.0, 6.0, 0.0], [2.0, 6.0, 0.0]],
    closed=True,
)
print(surface_face.addWire(inner) is None, len(surface_face.Wires))
segment = polygon.Edges[0].Curve
print(segment.TypeId, hasattr(segment, "StartPoint"), hasattr(segment, "EndPoint"))
# The `curve` verb reports OCCT's basis curve, so no edge here supplies `start`/`end`,
# and both members are absent. A payload that does carry them is still wrapped as
# `FreeCAD.Vector`s.
carried = shared.Curve(
    box.Edges[0],
    {"type": "Part::GeomLineSegment", "start": [1.0, 2.0, 3.0], "end": [4.0, 5.0, 6.0]},
)
print(isinstance(carried.StartPoint, FreeCAD.Vector), rounded(carried.StartPoint), rounded(carried.EndPoint))

# A wrong-width input is refused: a `Vector2d` has no `z` and is no 3-sequence.
try:
    box.translate(FreeCAD.Vector2d(1.0, 2.0))
except TypeError:
    print("TypeError")
else:
    print("no error")

# A refusal is a `ValueError`, raised by the doorway and not swallowed by the class.
bogus = shared.Shape({"$": "shape", "id": 999999})
try:
    bogus.Volume
except ValueError:
    print("ValueError")
else:
    print("no error")

# A shared shape is a property value: the document stores the handle it wraps, the same
# way assigning the handle itself does. The browser host's shell owns documents, so the
# contract uses the active one there and creates nothing.
from FreeCAD._shared import Document

document = FreeCAD.ActiveDocument
if document is None:
    document = FreeCAD.newDocument("PartShared")
objects = Document(document.Name)
body = objects.getObject("SharedBody")
if body is None:
    body = objects.addObject("Part::Feature", "SharedBody")
body.Shape = box
stored = body.Shape
# A read mints its own handle, so this compares identity, not the id.
print(type(stored).__name__, stored.isSame(box))

# `repr` reads the parked handle only: the format is fixed even though the id is this
# run's; the live shape follows the same format.
print(repr(shared.Shape({"$": "shape", "id": 7})))
print(repr(box).startswith("<Shape id="), repr(box) == repr(box))

# A geometry value class describes a curve with the same object the `curve` read
# answers, so `toShape()` is the one `makeEdge` verb and the edge shows it back.
line = shared.LineSegment([0.0, 0.0, 0.0], [10.0, 0.0, 0.0])
line_edge = line.toShape()
print(
    isinstance(line, shared.GeometryCurve),
    isinstance(line_edge, shared.Edge),
    line.TypeId,
    repr(line),
)
print(round(line_edge.Length, 3), rounded(line.StartPoint), rounded(line.EndPoint))
print(rounded(line.value(5.0)), rounded(line.tangent(0.0)))
print(isinstance(line.toShape(), shared.Edge) and line.toShape() is not line_edge)

# The circle keeps its frame, and `toShape(first, last)` trims the full kind to the
# matching arc kind. `isClosed` is the full-turn predicate upstream has.
circle = shared.Circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0)
circle_edge = circle.toShape()
print(circle.TypeId, circle.isClosed(), isinstance(circle, shared.Curve))
print(round(circle_edge.Length, 3), rounded(circle.Center), rounded(circle.Axis), round(circle.Radius, 3))
arc_edge = circle.toShape(0.0, 3.141592653589793)
print(arc_edge.Curve.TypeId, round(arc_edge.Length, 3))

# The arc value is the same geometry as trimming the full circle.
arc = shared.ArcOfCircle(circle, 0.0, 3.141592653589793)
print(arc.TypeId, rounded(arc.ParameterRange), round(arc.toShape().Length, 3))

# An ellipse is bounded in XY; the bounds are the exact fingerprint of its radii.
ellipse = shared.Ellipse([0.0, 0.0, 0.0], 3.0, 1.0)
ellipse_edge = ellipse.toShape()
print(
    ellipse.TypeId,
    ellipse.isClosed(),
    [
        round(getattr(ellipse_edge.BoundBox, name), 3)
        for name in ("XMin", "XMax", "YMin", "YMax")
    ],
)
ellipse_arc = shared.ArcOfEllipse(ellipse, 0.0, 1.5707963267948966)
print(ellipse_arc.TypeId, ellipse_arc.toShape().Curve.TypeId)

# A B-spline is built through points or from poles, each mapping onto an existing
# verb; `toShape` cannot be trimmed, and refuses rather than guessing.
spline = shared.BSplineCurve().interpolate(
    [
        [0.0, 0.0, 0.0],
        [5.0, 5.0, 0.0],
        [10.0, 0.0, 0.0],
    ]
)
spline_edge = spline.toShape()
print(
    spline.TypeId,
    spline_edge.Curve.TypeId,
    rounded(spline_edge.valueAt(spline_edge.FirstParameter)),
    rounded(spline_edge.valueAt(spline_edge.LastParameter)),
)
poles = shared.BSplineCurve().buildFromPoles(
    [
        [0.0, 0.0, 0.0],
        [5.0, 10.0, 0.0],
        [10.0, 0.0, 0.0],
    ],
    degree=2,
)
print(poles.Degree, poles.toShape().Curve.TypeId)
try:
    shared.BSplineCurve().toShape()
except ValueError:
    print("empty spline refused")
else:
    print("empty spline built")

# The module-level factories are the upstream convenience over the same classes.
print(
    round(shared.makeLine([0.0, 0.0, 0.0], [0.0, 0.0, 5.0]).Length, 3),
    round(shared.makeCircle(2.0).Length, 3),
)
print([round(getattr(shared.makeEllipse([0.0, 0.0, 0.0], 4.0, 2.0).BoundBox, name), 3) for name in ("XMin", "XMax")])

# An infinite line has no edge, and the refusal names the reason.
try:
    shared.GeometryCurve({"type": "Part::GeomLine", "origin": [0.0, 0.0, 0.0], "direction": [0.0, 0.0, 1.0]}).toShape()
except ValueError as error:
    print("infinite line refused" if "infinite line" in str(error) else "wrong refusal")
else:
    print("infinite line built")

# `Part.Point` is a geometry value: `toShape()` is the `Vertex` at its coordinates,
# and a vertex reads its point back as a `FreeCAD.Vector`.
point = shared.Point(1.0, 2.0, 3.0)
vertex = point.toShape()
print(
    isinstance(point, shared.Point),
    isinstance(vertex, shared.Vertex),
    vertex.ShapeType,
    rounded(vertex.Point),
)
print(rounded(shared.Point(FreeCAD.Vector(4.0, 5.0, 6.0)).toShape().Point))

# The rest of the shared `Shape` surface is one verb per member: producers answer a
# new handle, reads answer the value the verb reports. `Orientation` and the
# tolerance band queries are values, not handles.
print(box.Orientation, round(box.globalTolerance(), 6))
print(len(box.inTolerance(0.0, 1e-3)), len(box.overTolerance(1e-3)))
face_wire = box.Faces[0].outerWire()
print(face_wire.ShapeType, round(face_wire.Area, 3))
nurbs = box.toNurbs()
print(round(nurbs.Volume, 3), nurbs.isValid())

# An edge samples, splits and reports its seam and partner relationships.
edge = box.Edges[0]
samples = edge.discretize(0, 5)
print(
    len(samples),
    all(isinstance(point, FreeCAD.Vector) for point in samples),
    rounded(samples[0]) == rounded(edge.valueAt(edge.FirstParameter)),
    rounded(samples[-1]) == rounded(edge.valueAt(edge.LastParameter)),
)
low, high = edge.parameterRange
pieces = edge.splitEdge([(low + high) / 2.0])
print(len(pieces), all(isinstance(piece, shared.Edge) for piece in pieces))
lateral_seams = [candidate for candidate in cylinder.Edges if candidate.isSeam(lateral)]
print(len(lateral_seams), box.isPartner(moved))

# Producers: a loft between two wires, a ruled surface between two edges, a filled
# face from a boundary, and a shell from two boundary wires.
lower = shared.makePolygon([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]], closed=True)
upper = shared.makePolygon([[0.0, 0.0, 10.0], [10.0, 0.0, 10.0], [10.0, 10.0, 10.0], [0.0, 10.0, 10.0]], closed=True)
loft = shared.makeLoft([lower, upper])
print(loft.ShapeType, loft.isValid())
ruled = shared.makeRuledSurface(lower.Edges[0], upper.Edges[0])
print(ruled.ShapeType, ruled.isValid())
filled = shared.makeFilledFace(lower.Edges)
print(filled.ShapeType, round(filled.Area, 3))
print(shared.makeShellFromWires([lower, upper]).ShapeType)

# `makeWires` sorts connected edges into one wire.
joined = shared.makeCompound(
    [shared.makeLine([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]), shared.makeLine([1.0, 0.0, 0.0], [2.0, 0.0, 0.0])]
)
wires = joined.makeWires()
print(wires.ShapeType, len(wires.Wires))

# `revolve`, `scale` and `mirror` answer new handles and leave the source alone.
axis_edge = shared.makeLine([0.0, 5.0, 0.0], [10.0, 5.0, 0.0])
revolved = axis_edge.revolve([0.0, 0.0, 0.0], [1.0, 0.0, 0.0])
print(revolved.ShapeType, revolved.isValid())

# A profile on its own axis has no sweep. OCCT aborts the process for it, so the seam
# refuses it as a typed domain error before the kernel call.
try:
    shared.makeLine([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]).revolve(
        [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]
    )
except ValueError:
    print("degenerate revolve refused")
else:
    print("degenerate revolve built")
scaled = box.scale(2.0)
print(round(scaled.Volume, 3), round(box.Volume, 3))
print(round(box.mirror([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).Volume, 3))

# `subShapesOfType` lists an aggregate's members of a kind; a closed shell has no
# free boundary edges.
print(len(shared.Shell(box.Faces).shellFreeEdges()))

# The non-mutating aliases share one implementation with `translate`/`rotate`/`scale`
# and leave the source alone.
alias_moved = box.translated(FreeCAD.Vector(0.0, 0.0, 5.0))
print(round(alias_moved.BoundBox.ZMin, 3), round(box.BoundBox.ZMin, 3))
alias_turned = box.rotated(
    FreeCAD.Vector(0.0, 0.0, 0.0), FreeCAD.Vector(0.0, 0.0, 1.0), 90.0
)
print(round(alias_turned.Volume, 1), round(box.Volume, 1))
alias_scaled = box.scaled(2.0)
print(round(alias_scaled.Volume, 3))

# `ArcOfCircle(p1, p2, p3)` is the three-point form: the circumcircle is solved here
# and the range follows the ordering through the middle point.
three = shared.ArcOfCircle([10.0, 0.0, 0.0], [0.0, 10.0, 0.0], [-10.0, 0.0, 0.0])
print(
    three.TypeId,
    rounded(three.Center),
    round(three.Radius, 3),
    rounded(three.Axis),
    rounded(three.ParameterRange),
)
print(round(three.toShape().Length, 3))
wrapping = shared.ArcOfCircle([10.0, 0.0, 0.0], [0.0, -10.0, 0.0], [0.0, 10.0, 0.0])
print(rounded(wrapping.Axis), round(wrapping.toShape().Length, 3))
try:
    shared.ArcOfCircle([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0])
except ValueError:
    print("collinear arc refused")
else:
    print("collinear arc built")

# The module-level topology factories are the classes' verbs, and a geometry value
# answers an independent copy.
made_face = shared.makeFace([polygon])
made_shell = shared.makeShell(box.Faces)
made_solid = shared.makeSolid(box.Shells[0])
print(made_face.ShapeType, made_shell.ShapeType, made_solid.ShapeType)
print(
    isinstance(
        shared.LineSegment([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).copy(), shared.LineSegment
    )
)

# The elementary surfaces describe themselves and build the face over a parameter
# rectangle (`makeFaceOnBand`), the same verb the desktop classes call.
plane = shared.Plane([0.0, 0.0, 0.0], [0.0, 0.0, 1.0])
plane_face = plane.toShape(-5.0, 5.0, -5.0, 5.0)
print(
    isinstance(plane, shared.GeometrySurface),
    plane_face.ShapeType,
    round(plane_face.Area, 3),
)
cylinder_surface = shared.Cylinder(10.0, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0])
wall = cylinder_surface.toShape(0.0, 6.283185307179586, 0.0, 20.0)
print(wall.ShapeType, round(wall.Area, 1))
sphere_surface = shared.Sphere(10.0)
patch = sphere_surface.toShape(
    0.0, 6.283185307179586, -1.5707963267948966, 1.5707963267948966
)
print(patch.ShapeType, patch.isValid(), round(patch.Area, 1))
print(isinstance(plane.copy(), shared.Plane))

# `makeSweepSurface` is the module-level pipe: a circular profile along a line spine.
spine = shared.makeLine([0.0, 0.0, 0.0], [0.0, 0.0, 20.0])
profile = shared.Circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0).toShape()
swept = shared.makeSweepSurface(spine, profile)
print(swept.ShapeType, swept.isValid(), round(swept.Area, 1))

# `generalFuse` answers upstream's `(result, map)`: the fused shape and one split
# list per input, this shape first.
overlap = shared.makeBox(60.0, 40.0, 5.0, pnt=[30.0, 0.0, 0.0])
fused, splits = box.generalFuse([overlap])
print(round(fused.Volume, 1), len(splits), [len(pieces) for pieces in splits])

# `transformGeometry` is a gp_GTrsf: a non-uniform scale turns a circle into an
# ellipse, which a Placement or `scale` could not express.
matrix = FreeCAD.Matrix(
    2.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
)
disc_edge = shared.Circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 10.0).toShape()
disc = shared.Face([shared.Wire([disc_edge])])
ellipse_face = disc.transformGeometry(matrix)
print(round(disc.Area, 1), round(ellipse_face.Area, 1))
flat = [2.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
print(round(box.transformGeometry(flat).Volume, 1))

# `multiFuse` is `generalFuse` without the split map: one shape, many inputs.
many = box.multiFuse([overlap, shared.makeBox(5.0, 5.0, 5.0, pnt=[0.0, 60.0, 0.0])])
print(round(many.Volume, 1), many.ShapeType)

# `transformed` is the same gp_GTrsf verb under upstream's Base.Matrix spelling.
print(round(box.transformed(flat).Volume, 1))

# `removeInternalWires` mutates in place and answers the kernel's verdict, as
# upstream's binding does: a plate with a small round hole loses it.
outer = shared.Wire([shared.Circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0).toShape()])
inner = shared.Wire([shared.Circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1.0).toShape()])
plate = shared.Face([outer, inner])
before = round(plate.Area, 1)
removed = plate.removeInternalWires(5.0)
print(before, removed, round(plate.Area, 1))

# A shape with nothing to remove keeps its geometry and answers False.
plain = shared.makeBox(10.0, 10.0, 10.0)
print(plain.removeInternalWires(1.0), round(plain.Volume, 1))

# --- ElementMap reads ----------------------------------------------------------
# `getElement` resolves a positional name to the same wrapper the sub-shape lists
# hand out; `shapesByName` enumerates one kind keyed by name (FerroCAD's read, not
# upstream's `mapShapes` builder); `getElementHistory` is upstream's
# `(tag, original, [intermediates])`, or `None` when the shape carries no operation
# history. Only the set of names is promised across engines (the kernel's
# enumeration order is not), so the names are sorted before printing.
face1 = box.getElement("Face1")
print(face1.ShapeType, round(face1.Area, 3), isinstance(face1, shared.Face))
print(sorted(box.shapesByName("Face")))
print(len(box.shapesByName("Edge")), sorted(box.shapesByName("Edge"))[0])
print(round(box.getElement("Edge1").Length, 3))
print(face1.isSame(box.getElement("Face1")))
try:
    box.getElement("Face99")
except ValueError as error:
    print("missing element named", "Face99" in str(error))
print(box.getElement("Face99", silent=True) is None)
print(box.getElementHistory("Face1"))

# A boolean result now carries the operation's element map: the doorway records it
# beside the shape (`ferrocad_geom::lineage_store`), so this read has real
# provenance to consult. The names are the operands', so only the answer's shape is
# pinned: upstream's `(tag, original, [intermediates])`, or `None` when the map has
# nothing to say about the name.
history = cut.getElementHistory("Face1")
print(
    history is None
    or (isinstance(history, tuple) and len(history) == 3 and history[1] == "Face1")
)

# --- Topology aggregates and whole-shape edits --------------------------------
# `SubShapes` composes the per-kind reads coarsest first (the set is upstream's;
# the order is the kernel's within each kind), and `countElement` takes the same
# kind prefixes. A box has one solid, one shell, six faces, twelve edges and
# eight vertices, and no containers.
print(len(box.SubShapes), sorted({sub.ShapeType for sub in box.SubShapes}))
print(
    box.countElement("Solid"),
    box.countElement("Shell"),
    box.countElement("Face"),
    box.countElement("Edge"),
    box.countElement("Vertex"),
    box.countElement("Compound"),
    box.countElement("CompSolid"),
)
print(len(box.Compounds), len(box.CompSolids))

# `transformShape` mutates in place and answers the shape (this wrapper) unless
# `copy=True`, which leaves the source alone.
moving = shared.makeBox(10.0, 10.0, 10.0)
moved = moving.transformShape(matrix)
print(moved is moving, round(moving.Volume, 1))
kept = shared.makeBox(10.0, 10.0, 10.0)
moved_copy = kept.transformShape(matrix, True)
print(round(kept.Volume, 1), round(moved_copy.Volume, 1))

# `reverse` mutates in place and answers `None`. The volume is signed from the
# shape's orientation, as upstream's `BRepGProp::VolumeProperties` mass is, so a
# reversed solid reports the opposite sign.
reversible = shared.makeBox(10.0, 10.0, 10.0)
print(reversible.reverse(), reversible.Orientation, round(reversible.Volume, 1))

# `clearCache` answers the shape; `hashCode` is equal for `isSame` shapes and
# ignores the `upper` bound, as upstream's binding does.
print(box.clearCache() is box, round(box.Volume, 1))
edge1 = box.Edges[0]
print(edge1.hashCode() == box.Edges[0].hashCode(), box.hashCode(100) == box.hashCode())

# `dumps`/`exportBrepToString` answer the same BREP text, and `loads` /
# `importBrepFromString` replace a shape in place from it, so a round trip
# restores the geometry. A text the kernel cannot read raises and leaves the
# shape as it was.
brep_text = box.dumps()
print(len(brep_text) > 100, brep_text == box.exportBrepToString())
reloaded = shared.makeBox(1.0, 1.0, 1.0)
print(reloaded.loads(brep_text), round(reloaded.Volume, 1), reloaded.ShapeType)
imported = shared.makeBox(1.0, 1.0, 1.0)
print(imported.importBrepFromString(brep_text), round(imported.Volume, 1))
try:
    imported.loads("this is not brep")
except ValueError:
    print("bad brep refused", round(imported.Volume, 1))

# The repair family: `check` raises on an invalid shape and answers None; `fix`
# answers whether the result is valid (and may replace the geometry); the
# tolerance setters mutate the shared sub-shape tolerances in place.
print(box.check())
repaired = shared.makeBox(10.0, 10.0, 10.0)
print(repaired.fix(0.0), round(repaired.Volume, 1))
print(round(repaired.getTolerance(), 7))
print(repaired.fixTolerance(1e-5), round(repaired.getTolerance(), 7))
print(repaired.limitTolerance(1e-3, 1e-2), round(repaired.getTolerance(), 7))
print(repaired.limitTolerance(1e-6, 1e-4), round(repaired.getTolerance(), 7))

# Copy-on-write: a tolerance change lands on the wrapper's own handle, so the
# shape it was read from keeps its own tolerances. Upstream mutates the shared
# TShape in place, which would change the parent too; that is the deliberate
# difference that keeps a Part verb from editing a document property.
parent = shared.makeBox(10.0, 10.0, 10.0)
face = parent.Faces[0]
face.fixTolerance(1e-5)
print(round(face.getTolerance(), 7), round(parent.getTolerance(), 7))

# --- Upstream `Shape` members added for Part compatibility ----------------------
# `isInfinite` measures the shape's expansion: a solid box is bounded.
print(box.isInfinite())

# `slices` composes one `slice` per distance and parks the wires together as one
# compound.
sections = box.slices(FreeCAD.Vector(0.0, 0.0, 1.0), [1.0, 4.0])
print(sections.ShapeType, len(sections.Wires))

# `findSubShape` resolves a sub-shape to upstream's `(kind, 1-based index)`; a
# foreign shape is not a sub-shape and answers `(None, 0)`.
print(box.findSubShape(box.Faces[0]))
print(box.findSubShape(shared.makeBox(1.0, 1.0, 1.0).Faces[0]))

# `defeaturing` removes faces and heals the gap. A bore through the block is
# closed by removing its cylindrical wall, leaving the solid at its original
# volume.
block = shared.makeBox(20.0, 20.0, 20.0)
bore = shared.makeCylinder(4.0, 20.0, base=FreeCAD.Vector(10.0, 10.0, 0.0))
drilled = block.cut(bore)
bore_wall = [face for face in drilled.Faces if hasattr(face.Surface, "Radius")]
healed = drilled.defeaturing(bore_wall)
print(round(healed.Volume, 1), healed.ShapeType)

# Projection takes the target as the receiver: a wire above a plate is cast onto
# it, parallel along -Z and from a viewpoint above.
plate = shared.Face(
    [
        shared.makePolygon(
            [
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [10.0, 10.0, 0.0],
                [0.0, 10.0, 0.0],
                [0.0, 0.0, 0.0],
            ]
        )
    ]
)
tool_wire = shared.makePolygon(
    [[2.0, 2.0, 5.0], [8.0, 2.0, 5.0], [8.0, 8.0, 5.0]]
)
parallel = plate.makeParallelProjection(tool_wire, FreeCAD.Vector(0.0, 0.0, -1.0))
print(parallel.ShapeType, len(parallel.Edges), parallel.isValid())
perspective = plate.makePerspectiveProjection(
    tool_wire, FreeCAD.Vector(5.0, 5.0, 20.0)
)
print(perspective.ShapeType, len(perspective.Edges) > 0, perspective.isValid())

# `makeOffset2D` offsets a face in its plane; the plate grows by a 5-wide band
# with rounded corners.
grown = plate.makeOffset2D(5.0)
print(grown.ShapeType, grown.isValid(), round(grown.Area, 1))

# `childShapes` is one topology level down (a solid answers its shell), and
# `ancestorsOfType` walks up only: an edge has two face ancestors and no vertex
# ancestors. Both a string and a shared class name the kind.
children = box.childShapes()
print(len(children), children[0].ShapeType)
edge = box.Edges[0]
print(len(box.ancestorsOfType(edge, "Face")), len(box.ancestorsOfType(edge, shared.Face)))
print(len(box.ancestorsOfType(edge, "Vertex")))

# `proximity` reports the face indexes within a tolerance: a shape is all its faces
# close to itself, and a far box answers nothing.
near_first, near_second = box.proximity(box)
print("proximity", len(near_first), len(near_second))
far_box = shared.makeBox(1.0, 1.0, 1.0, FreeCAD.Vector(100.0, 100.0, 100.0))
far_first, far_second = box.proximity(far_box)
print("apart", far_first, far_second)

# --- Curve and surface calculus ------------------------------------------------
# The analytic reads on `Edge` and `Face`. Every number is a kernel answer rounded
# to the digits a script prints, and each one crosses the doorway, so the two
# engines must agree.
edge = box.Edges[0]
t = (edge.parameterRange[0] + edge.parameterRange[1]) / 2.0
print(round(edge.curvatureAt(t), 3))
print(
    rounded(edge.derivative1At(t)),
    rounded(edge.derivative2At(t)),
    rounded(edge.derivative3At(t)),
)

# A straight edge has no centre of curvature; a cylinder's circular edge does, and
# it sits on the axis.
circle = shared.makeCylinder(10.0, 5.0).Edges[0]
s = (circle.parameterRange[0] + circle.parameterRange[1]) / 2.0
print(rounded(circle.centerOfCurvatureAt(s)))

# A box face is planar: the normal is constant and both principal curvatures
# vanish, which keeps these lines deterministic on both engines.
face = box.Faces[0]
u = (face.parameterRange[0] + face.parameterRange[1]) / 2.0
v = (face.parameterRange[2] + face.parameterRange[3]) / 2.0
print(rounded(face.normalAt(u, v)))
print(tuple(round(value, 3) + 0.0 for value in face.curvatureAt(u, v)))
print(rounded(face.derivative1At(u, v)[0]), rounded(face.derivative1At(u, v)[1]))
print(rounded(face.derivative2At(u, v)[0]), rounded(face.derivative2At(u, v)[1]))

# `Surface.value` is the same evaluation through the face's backing surface.
print(rounded(face.Surface.value(u, v)))

# --- Curve and surface calculus, second slice ---------------------------------
# An edge reports the vertices it starts and ends at, in its own orientation.
edge = box.Edges[0]
first, last = edge.firstVertex(), edge.lastVertex()
print(first.ShapeType, last.ShapeType)
print(rounded(first.Point), rounded(last.Point))

# A face's pcurve for one of its own edges: the 2-D curve, its span, and the
# `(u, v)` its midpoint maps to. The pcurve shares the edge's parameterisation.
face = box.Faces[0]
curve, curve_first, curve_last = face.curveOnSurface(face.Edges[0])
uv = curve.value((curve_first + curve_last) / 2.0)
print(curve is not None, round(curve_first, 3), round(curve_last, 3))
print(round(uv.x, 3), round(uv.y, 3))

# The face's parameter domain: its centre is inside, a far point is outside.
u = (face.parameterRange[0] + face.parameterRange[1]) / 2.0
v = (face.parameterRange[2] + face.parameterRange[3]) / 2.0
print(face.isPartOfDomain(u, v), face.isPartOfDomain(u + 100000.0, v))

# The backing surface reports its own normal, with no face orientation applied, so
# a reversed face's surface normal is the opposite of `Face.normalAt`. The plane's
# curvature is zero, and a sphere gives the finite case for the untrimmed bounds.
surface = face.Surface
print(rounded(surface.normal(u, v)))
print(rounded(surface.parameter(FreeCAD.Vector(0.0, 20.0, 2.5))))
print(tuple(round(value, 3) + 0.0 for value in surface.curvature(u, v)))
print(tuple(round(value, 3) + 0.0 for value in sphere.Faces[0].Surface.bounds()))

# `validate` repairs in place and answers None; a valid face keeps its area.
print(face.validate() is None, round(face.Area, 3))

# `AttachEngine` is a read-only engine value: the constructor, the full upstream
# mode/ref-type catalogue, and the mode/ref-type metadata.
engine = shared.AttachEngine()
print(engine.AttacherType, engine.Mode, engine.Reverse, round(engine.Parameter, 3))
print(len(engine.CompleteModeList), len(engine.CompleteRefTypeList))
print(engine.getRefTypeInfo("Face")["Rank"], engine.downgradeRefType("Circle"))
print(engine.isFittingRefType("Face", "Any"), engine.isFittingRefType("Vertex", "Face"))
mode = engine.getModeInfo("ObjectXY")
print(mode["ModeIndex"], len(mode["ReferenceCombinations"]))
print(engine.copy().AttacherType == engine.AttacherType)

# --- B-spline curve state and editing -----------------------------------------
# The shared `BSplineCurve` holds the whole control-point description as a value.
# A cubic through four poles has degree 3, the knots `[0, 1]` and the clamped
# `(4, 4)` multiplicities; `increaseDegree`, `insertKnots` and `setKnot` go through
# the one `BsplineEdit` seam, and `toShape()` parks the edge the state describes.
cubic = shared.BSplineCurve(
    [
        [0.0, 0.0, 0.0],
        [1.0, 2.0, 0.0],
        [3.0, 2.0, 0.0],
        [4.0, 0.0, 0.0],
    ],
    degree=3,
)
print(cubic.Degree, cubic.NbPoles, cubic.isPeriodic(), cubic.isRational())
print(len(cubic.getKnots()), cubic.getKnots()[0], cubic.getKnots()[-1])
print(rounded(cubic.getPole(1)), rounded(cubic.getPole(4)))
print(cubic.FirstParameter, cubic.LastParameter)
print(rounded(cubic.toShape().valueAt(cubic.FirstParameter)))
cubic.increaseDegree(4)
print(cubic.Degree, cubic.NbPoles)
cubic.insertKnots([0.5], [1])
print(len(cubic.getKnots()), cubic.getKnot(2), cubic.getMultiplicity(2), cubic.NbPoles)
cubic.setKnot(2, 0.25)
print(cubic.getKnot(2), cubic.getMultiplicity(2), cubic.NbPoles)
print(rounded(cubic.getPole(1)))
print(cubic.toShape().ShapeType)

# --- B-spline segmentation, knot removal and periodicity ----------------------
# The last four names on the class are real edits too: `segment` restricts the
# curve in place, `removeKnot` answers upstream's boolean (a kernel refusal
# leaves the state alone), and the periodicity pair converts the state through
# `SetPeriodic`/`SetNotPeriodic`.
trimmed = shared.BSplineCurve(
    [
        [0.0, 0.0, 0.0],
        [1.0, 2.0, 0.0],
        [3.0, 2.0, 0.0],
        [4.0, 0.0, 0.0],
    ],
    degree=3,
)
trimmed.segment(0.0, 0.5)
print(round(trimmed.FirstParameter, 6), round(trimmed.LastParameter, 6), trimmed.NbPoles)
trimmed.insertKnots([0.25], [2])
print(trimmed.getMultiplicity(2), trimmed.NbPoles)
print(trimmed.removeKnot(2, 1, 1e-7), trimmed.getMultiplicity(2), trimmed.NbPoles)
closed = shared.BSplineCurve(
    [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, -1.0, 0.0],
    ],
    degree=3,
    periodic=True,
)
print(closed.NbPoles, closed.isPeriodic())
closed.setNotPeriodic()
print(closed.isPeriodic(), closed.NbPoles, len(closed.getKnots()))

# --- Surface periodicity ------------------------------------------------------
# `isUPeriodic`/`isVPeriodic`/`UPeriod`/`VPeriod` read the kernel's `Geom_Surface`
# answers. A plane is periodic in neither parameter; a cylinder and a sphere wrap
# in U only. The face-backed `Surface` reports the same values as the standalone
# class, through the `surfacePeriodicity` verb.
print(plane.isUPeriodic(), plane.isVPeriodic(), plane.UPeriod(), plane.VPeriod())
print(
    cylinder_surface.isUPeriodic(),
    cylinder_surface.isVPeriodic(),
    round(cylinder_surface.UPeriod(), 6),
    cylinder_surface.VPeriod(),
)
print(
    sphere_surface.isUPeriodic(),
    sphere_surface.isVPeriodic(),
    round(sphere_surface.UPeriod(), 6),
    sphere_surface.VPeriod(),
)
plane_readback = plane_face.Surface
print(
    plane_readback.isUPeriodic(),
    plane_readback.isVPeriodic(),
    plane_readback.UPeriod(),
    plane_readback.VPeriod(),
)
wall_readback = wall.Surface
print(
    wall_readback.isUPeriodic(),
    round(wall_readback.UPeriod(), 6),
    wall_readback.isVPeriodic(),
    wall_readback.VPeriod(),
)
