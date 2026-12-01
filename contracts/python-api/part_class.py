"""The shared Python `Part` class, run under both engines with one expected output.

`python/_part_shared.py` is installed as `Part._shared` by each harness: CPython on
the desktop imports it from `PYTHON_DIR`, RustPython in the browser gets the same
source embedded. Every value here therefore crosses the one geometry doorway
(`Part.call`, or `Part.dispatch` when a build has it), so a line that matches on both
engines is what keeps the shared class honest. Numbers are rounded; the class must be
right to the digits a script prints, not to OCCT's last bit.
"""

import Part

shared = Part._shared


def rounded(values):
    """Round a vector, folding `-0.0` to `0.0` so a zero's sign never leaks."""
    return [round(value, 3) + 0.0 for value in values]


# A box is measured from one cached `massProperties` answer, and its element lists are
# wrapped `Shape`s, not raw handles.
box = shared.makeBox(60.0, 40.0, 5.0)
print(round(box.Volume, 3), round(box.Area, 3))
print(rounded(box.CenterOfMass))
print(rounded(box.BoundBox["min"]), rounded(box.BoundBox["max"]))
print(box.ShapeType)
print(len(box.Faces), len(box.Edges), len(box.Vertexes), len(box.Solids), len(box.Shells), len(box.Wires))
print(box.isValid(), box.isNull(), all(isinstance(face, shared.Shape) for face in box.Faces))

# A face's surface carries the kind and the frame the kind has: here a plane, so the
# `Axis` is its normal and `Position` its origin.
face = box.Faces[0]
surface = face.Surface
print(isinstance(surface, shared.Surface), surface.TypeId)
print(rounded(surface.Axis), rounded(surface.Position))

# A cylinder adds the kind's own fields: its lateral face answers a radius and an axis.
cylinder = shared.makeCylinder(10.0, 20.0)
print(round(cylinder.Volume, 1))
lateral = [candidate for candidate in cylinder.Faces if candidate.Surface.Radius is not None][0]
print(lateral.Surface.TypeId, round(lateral.Surface.Radius, 3), rounded(lateral.Surface.Axis))

# An edge's analytic curve: OCCT reports a box edge as an unbounded line, so the payload
# carries an origin and a direction but no `start`/`end`/`first`/`last`; the endpoints
# come from the edge's own `parameterRange` verb and `value` at its ends.
edge = box.Edges[0]
curve = edge.Curve
print(isinstance(curve, shared.Curve), curve.TypeId)
print(curve.StartPoint is None, curve.EndPoint is None, curve.ParameterRange is None)
edge_range = edge.parameterRange
print(rounded(edge_range))
print(rounded(curve.value(edge_range[0])), rounded(curve.value(edge_range[1])))
print(rounded(curve.tangent(edge_range[0])))

# A sphere's seam edge is a bounded arc, so its curve does carry `ParameterRange`.
sphere = shared.makeSphere(10.0)
arc = None
for candidate in sphere.Edges:
    candidate_curve = candidate.Curve
    if candidate_curve is not None and candidate_curve.ParameterRange is not None:
        arc = candidate_curve
        break
print(arc.TypeId, rounded(arc.ParameterRange))
arc_range = arc.ParameterRange
print(rounded(arc.value(arc_range[0])), rounded(arc.tangent(arc_range[0])))

# Transforms answer new handles and leave the original alone.
moved = box.translate([0.0, 0.0, 10.0])
rotated = box.rotate([0.0, 0.0, 1.0], 90.0)
tool = shared.makeCylinder(5.0, 10.0, base=[30.0, 20.0, -1.0])
cut = box.cut(tool)
print(round(moved.Volume, 1), round(rotated.Volume, 1), round(cut.Volume, 1), round(box.Volume, 1) == 12000.0)

# The display mesh is `(positions, facets)`: positions are whole points, and every facet
# indexes one of them as a triangle.
positions, facets = box.tessellate(0.5)
print(
    len(positions),
    len(facets),
    all(len(position) == 3 for position in positions),
    all(len(facet) == 3 for facet in facets),
    max(max(facet) for facet in facets) < len(positions),
)

# Point membership and the gap between two boxes.
print(box.isInside([30.0, 20.0, 2.5]), box.isInside([-1.0, 0.0, 0.0]))
print(round(box.distToShape(moved)["distance"], 3))

# Whole-shape copies keep the geometry through every conversion.
print(
    round(box.copy().Volume, 3),
    round(box.cleaned().Volume, 3),
    round(box.removeSplitter().Volume, 3),
    round(box.reversed().Volume, 3),
)

# A placement round-trips through the one `setPlacement`/`placement` pair.
placed = box.copy()
placed.Placement = {"$": "placement", "base": [10.0, 20.0, 30.0], "rotation": [1.0, 0.0, 0.0, 0.0]}
read_back = placed.Placement
print(rounded(read_back["base"]), rounded(read_back["rotation"]))

# The other primitives, and the compound/polygon builders, share the same doorway.
print(round(sphere.Volume, 1), round(shared.makeCone(10.0, 0.0, 20.0).Volume, 1))
pair = shared.makeCompound([box, moved])
print(round(pair.Volume, 1))
polygon = shared.makePolygon([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]], closed=True)
profile = shared.Face([polygon])
print(polygon.ShapeType, profile.ShapeType, profile.isValid())

# A refusal is a `ValueError`, raised by the doorway and not swallowed by the class.
bogus = shared.Shape({"$": "shape", "id": 999999})
try:
    bogus.Volume
except ValueError:
    print("ValueError")
else:
    print("no error")

# `repr` reads the parked handle only: the format is fixed even though the id is this
# run's; the live shape follows the same format.
print(repr(shared.Shape({"$": "shape", "id": 7})))
print(repr(box).startswith("<Shape id="), repr(box) == repr(box))
