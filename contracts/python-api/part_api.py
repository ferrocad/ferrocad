"""The geometry doorway, run under both engines with the same expected output.

A box is built, measured, meshed, assigned to a document object's `Shape`, and read
back as the same handle; then spheres, cones, booleans, transforms and a compound, a
release, and two refusals. The answers come from `ferrocad_part::geometry` and
`ferrocad_core::ops` on both sides, so a shared Python `Part` class can rely on them
and a new verb needs no per-engine code.
"""

import json

import Part


def call(**request):
    reply = json.loads(Part.call(json.dumps(request)))
    if not reply.get("ok"):
        raise ValueError(reply.get("error"))
    return reply.get("result")


box = call(call="makeBox", length=60.0, width=40.0, height=5.0)["shape"]
print(box["$"], isinstance(box["id"], int) and box["id"] > 0)

volume = call(call="volume", shape=box)
print(round(volume["volume"], 3), round(volume["area"], 3))

bounds = call(call="boundBox", shape=box)["boundBox"]
print(
    [round(value, 3) for value in bounds["min"]],
    [round(value, 3) for value in bounds["max"]],
)

mesh = call(call="tessellate", shape=box, tolerance=0.1)
print(mesh["triangles"] > 0, mesh["points"] > 0, mesh["edges"] > 0)

# The payload is the display mesh itself: positions and facets agree with the counts and
# every facet indexes a position, so a renderer or a `Shape.tessellate` wrapper reads it.
print(
    len(mesh["positions"]) == mesh["points"],
    len(mesh["normals"]) in (0, mesh["points"]),
    len(mesh["facets"]) == mesh["triangles"],
    max(max(facet) for facet in mesh["facets"]) < mesh["points"],
)

cylinder = call(call="makeCylinder", radius=10.0, height=20.0)["shape"]
print(round(call(call="volume", shape=cylinder)["volume"], 1))

# Growing the surface is one edit: these verbs are the same `Part.call` path, so both
# engines reach them with no per-engine code.
sphere = call(call="makeSphere", radius=10.0)["shape"]
print(round(call(call="volume", shape=sphere)["volume"], 1))

cone = call(call="makeCone", radius1=10.0, radius2=0.0, height=20.0)["shape"]
print(round(call(call="volume", shape=cone)["volume"], 1))

pin = call(
    call="makeCylinder",
    radius=5.0,
    height=10.0,
    base=[30.0, 20.0, -1.0],
    direction=[0.0, 0.0, 1.0],
)["shape"]
cut = call(call="cut", shape=box, tool=pin)["shape"]
print(call(call="volume", shape=cut)["volume"] < 12000.0)

# A dress-up is a verb over the same helper the desktop binding's native
# `makeFillet`/`makeChamfer` call, so both engines answer the same shape.
edges = call(call="edges", shape=box)["shapes"]
filleted = call(call="makeFillet", shape=box, radius=2.0, edges=[edges[0]])["shape"]
print(call(call="volume", shape=filleted)["volume"] < 12000.0)
bevelled = call(call="makeChamfer", shape=box, distance=2.0, edges=[edges[0]])["shape"]
print(call(call="volume", shape=bevelled)["volume"] < 12000.0)

moved = call(call="translate", shape=box, vector=[0.0, 0.0, 10.0])["shape"]
moved_bounds = call(call="boundBox", shape=moved)["boundBox"]
print(
    [round(value, 3) for value in moved_bounds["min"]],
    [round(value, 3) for value in moved_bounds["max"]],
)

rotated = call(call="rotate", shape=box, axis=[0.0, 0.0, 1.0], angle=90.0)["shape"]
print(round(call(call="volume", shape=rotated)["volume"], 1))

pair = call(call="makeCompound", shapes=[box, moved])["shape"]
mass = call(call="massProperties", shape=pair)
print(round(mass["volume"], 1), [round(value, 1) for value in mass["centerOfMass"]])

# Reads are verbs too: type, validity, area and the element lists need no per-engine
# code either.
print(call(call="shapeType", shape=box)["shapeType"])
print(call(call="isValid", shape=box)["valid"], call(call="isNull", shape=box)["null"])
print(round(call(call="area", shape=box)["area"], 1))
print([round(value, 1) for value in call(call="centerOfMass", shape=box)["centerOfMass"]])
print(
    len(call(call="faces", shape=box)["shapes"]),
    len(call(call="edges", shape=box)["shapes"]),
    len(call(call="vertexes", shape=box)["shapes"]),
)

# A wire and a face are built from handles a read verb handed back.
face = call(call="makeFace", wires=[call(call="wires", shape=box)["shapes"][0]])["shape"]
print(call(call="shapeType", shape=face)["shapeType"], call(call="isValid", shape=face)["valid"])
wire2 = call(call="makeWire", edges=call(call="edges", shape=face)["shapes"])["shape"]
print(call(call="shapeType", shape=wire2)["shapeType"])

# A polygon, a face's surface, its outer wire and a whole placement are verbs too.
poly = call(
    call="makePolygon",
    points=[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]],
    closed=True,
)["shape"]
print(call(call="shapeType", shape=poly)["shapeType"], call(call="isValid", shape=poly)["valid"])

face = call(call="faces", shape=box)["shapes"][0]
print(call(call="surfaceType", shape=face)["surfaceType"] is not None)
print(call(call="surface", shape=face)["surface"]["type"])
outer = call(call="outerWire", shape=face)["wire"]
print(call(call="shapeType", shape=outer)["shapeType"])

# An edge's analytic curve and a handle's recorded placement are reads too.
edge = call(call="edges", shape=box)["shapes"][0]
print(call(call="curveType", shape=edge)["curveType"])
print(call(call="curve", shape=edge)["curve"]["type"])

pl = call(call="placement", shape=moved)["placement"]
print([round(v, 3) for v in pl["base"]], [round(v, 1) for v in pl["rotation"]])

# A shape is evaluable: an edge's range, a point at a parameter and its tangent, and a
# face's UV range with the point at a corner.
edge_range = call(call="parameterRange", shape=edge)["range"]
print([round(v, 3) for v in edge_range])
midpoint = call(
    call="valueAt", shape=edge, parameter=(edge_range[0] + edge_range[1]) / 2.0
)["point"]
print([round(v, 3) for v in midpoint])
print([round(v, 3) for v in call(call="tangent", shape=edge, parameter=edge_range[0])["tangent"]])

face_range = call(call="parameterRange", shape=face)["range"]
print(len(face_range), face_range[0] <= face_range[1], face_range[2] <= face_range[3])
corner = call(call="faceValueAt", shape=face, u=face_range[0], v=face_range[2])["point"]
print([round(v, 3) for v in corner])

# The solid builders share the same doorway: a vertex round-trips its point.
vertex = call(call="makeVertex", point=[1.0, 2.0, 3.0])["shape"]
print(call(call="vertexPoint", shape=vertex)["point"])

placed = call(
    call="setPlacement",
    shape=box,
    placement={"$": "placement", "base": [0.0, 0.0, 10.0], "rotation": [1.0, 0.0, 0.0, 0.0]},
)["shape"]
placed_bounds = call(call="boundBox", shape=placed)["boundBox"]
print(
    [round(value, 3) for value in placed_bounds["min"]],
    [round(value, 3) for value in placed_bounds["max"]],
)

# `setPlacement` is absolute, and `placement` reads back what was set.
set_abs = call(
    call="setPlacement",
    shape=box,
    placement={"$": "placement", "base": [5.0, 0.0, 0.0], "rotation": [1.0, 0.0, 0.0, 0.0]},
)["shape"]
print([round(v, 1) for v in call(call="placement", shape=set_abs)["placement"]["base"]])

# A handle becomes a property value, and the property reads back the same handle: the
# document stores a clone that keeps the shape's identity.
import FreeCAD
from FreeCAD._shared import Document as SharedDocument

doc = FreeCAD.ActiveDocument
if doc is None:
    doc = FreeCAD.newDocument("Geometry")
shared = SharedDocument(doc.Name)
body = shared.getObject("Body")
if body is None:
    body = shared.addObject("Part::Feature", "Body")
body.Shape = box
read_back = body.Shape
print(type(read_back).__name__, round(read_back.Volume, 3))

# A `Placement` write moves the stored geometry, so `obj.Shape` is world-space on
# every host — not only the desktop binding that used to own the re-bake. The written
# placement is also the datum a later move composes from.
body.Placement = FreeCAD.Placement(FreeCAD.Vector(0.0, 0.0, 7.0), FreeCAD.Rotation())
print(round(body.Shape.BoundBox.ZMin, 3), round(body.Placement.Base.z, 3))

# A shape that carries its own placement hands it to the object, so the datum is the
# shape's frame on both engines (not only the desktop, where the mirror used to live).
placed_shape = call(
    call="setPlacement",
    shape=box,
    placement={
        "$": "placement",
        "base": [1.0, 2.0, 3.0],
        "rotation": [1.0, 0.0, 0.0, 0.0],
    },
)["shape"]
placed_body = shared.addObject("Part::Feature", "PlacedBody")
placed_body.Shape = placed_shape
print(
    [
        round(v, 1)
        for v in (
            placed_body.Placement.Base.x,
            placed_body.Placement.Base.y,
            placed_body.Placement.Base.z,
        )
    ]
)

# The doorway is one router: `Part.call` is the `"part"` namespace, and the document
# entry points reach the same verbs.
import ferrocad

part_call = call(call="volume", shape=box)
via_call = json.loads(
    ferrocad.call(json.dumps({"namespace": "part", "call": "volume", "shape": box}))
)
via_dispatch = ferrocad.dispatch(
    {"namespace": "part", "call": "volume", "shape": box}
)
same = (
    part_call["volume"]
    == via_call["result"]["volume"]
    == via_dispatch["result"]["volume"]
)
print(via_call["ok"], same)
print(json.loads(ferrocad.call('{"namespace": "nope", "call": "x"}'))["ok"])

# Whole-shape operations: copies and conversions keep the geometry, and the
# measurements are plain values a shared class can hand back.
copy = call(call="copyShape", shape=box)["shape"]
print(round(call(call="volume", shape=copy)["volume"], 3))
print(call(call="isClosed", shape=box)["closed"])
print(call(call="getTolerance", shape=box)["tolerance"] > 0.0)
print(
    call(call="isInside", shape=box, point=[30.0, 20.0, 2.5])["inside"],
    call(call="isInside", shape=box, point=[-1.0, 0.0, 0.0])["inside"],
)

distance = call(call="distToShape", shape=box, other=moved)
print(round(distance["distance"], 3), [round(value, 3) for value in distance["second"]])

optimal = call(call="optimalBoundBox", shape=box)["boundBox"]
print(
    [round(value, 3) for value in optimal["min"]],
    [round(value, 3) for value in optimal["max"]],
)

wires = call(call="slice", shape=box, direction=[0.0, 0.0, 1.0], distance=2.5)["shapes"]
print(len(wires), call(call="shapeType", shape=wires[0])["shapeType"])

fused = call(call="generalFuse", shapes=[box, moved])["shape"]
print(round(call(call="volume", shape=fused)["volume"], 1))

nurbs = call(call="toNurbs", shape=box)["shape"]
print(round(call(call="volume", shape=nurbs)["volume"], 1))

# Transforms: a uniform scale about a point, and a mirror about a plane.
scaled = call(call="scale", shape=box, factor=2.0)["shape"]
scaled_bounds = call(call="boundBox", shape=scaled)["boundBox"]
print(
    [round(value, 3) for value in scaled_bounds["max"]],
    round(call(call="volume", shape=scaled)["volume"], 1),
)

centered = call(call="scale", shape=box, factor=0.5, center=[30.0, 20.0, 0.0])["shape"]
centered_bounds = call(call="boundBox", shape=centered)["boundBox"]
print(
    [round(value, 3) for value in centered_bounds["min"]],
    [round(value, 3) for value in centered_bounds["max"]],
)

mirrored = call(call="mirror", shape=box, normal=[1.0, 0.0, 0.0])["shape"]
mirrored_bounds = call(call="boundBox", shape=mirrored)["boundBox"]
print(
    [round(value, 3) for value in mirrored_bounds["min"]],
    [round(value, 3) for value in mirrored_bounds["max"]],
)

# Identity and orientation: three questions the kernel answers differently.
print(
    call(call="isSame", shape=box, other=box)["same"],
    call(call="isEqual", shape=box, other=box)["equal"],
    call(call="isPartner", shape=box, other=box)["partner"],
)
print(
    call(call="isSame", shape=box, other=copy)["same"],
    call(call="isEqual", shape=box, other=copy)["equal"],
)
print(call(call="orientation", shape=box)["orientation"])
print(call(call="orientation", shape=call(call="reversed", shape=box)["shape"])["orientation"])
print(
    call(
        call="orientation",
        shape=call(call="withOrientation", shape=box, orientation="Reversed")["shape"],
    )["orientation"]
)
print(
    call(call="orientation", shape=call(call="complement", shape=box)["shape"])["orientation"]
)

face_edge = call(call="edges", shape=face)["shapes"][0]
print(
    call(call="isDegenerate", shape=face_edge)["degenerate"],
    call(call="isSeam", shape=face_edge, face=face)["seam"],
)

# Aggregates: enumerate a compound's own kind, sort edges into wires, and section two
# solids that overlap.
nested = call(
    call="subShapesOfType", shape=call(call="makeCompound", shapes=[box, moved])["shape"], kind="Compound"
)["shapes"]
print(len(nested), call(call="shapeType", shape=nested[0])["shapeType"])

wires = call(
    call="makeWires",
    shape=call(call="makeCompound", shapes=call(call="edges", shape=box)["shapes"])["shape"],
)["shape"]
print(call(call="shapeType", shape=wires)["shapeType"], len(call(call="wires", shape=wires)["shapes"]))

overlapping = call(call="translate", shape=box, vector=[0.0, 0.0, 2.5])["shape"]
meeting = call(call="section", shape=box, other=overlapping)["shape"]
print(call(call="shapeType", shape=meeting)["shapeType"], len(call(call="edges", shape=meeting)["shapes"]))

# Curves are shapes too: an interpolated edge and a pole-driven one park handles.
interpolated = call(
    call="makeBSplineEdge",
    points=[[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [20.0, 0.0, 0.0]],
)["shape"]
print(
    call(call="shapeType", shape=interpolated)["shapeType"],
    call(call="isValid", shape=interpolated)["valid"],
)

poles = call(
    call="makeBSplinePoles",
    poles=[[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [20.0, 0.0, 0.0]],
    degree=2,
)["shape"]
print(call(call="shapeType", shape=poles)["shapeType"])

# The analytic curve behind a B-spline edge carries its degree and poles, so a shared
# class reads `Curve.Degree`/`Curve.NbPoles` off the same value.
bspline_curve = call(call="curve", shape=interpolated)["curve"]
print(bspline_curve["type"], bspline_curve["degree"], len(bspline_curve["poles"]))

# A profile revolved about the Z axis is the `Part.makeRevolution` workflow.
profile = call(
    call="makePolygon",
    points=[[10.0, 0.0, 0.0], [20.0, 0.0, 0.0], [20.0, 0.0, 10.0], [10.0, 0.0, 10.0]],
    closed=True,
)["shape"]
profile_face = call(call="makeFace", wires=[profile])["shape"]
revolved = call(
    call="makeRevolution", shape=profile_face, axis=[0.0, 0.0, 1.0], angle=90.0
)["shape"]
print(
    call(call="shapeType", shape=revolved)["shapeType"],
    call(call="isValid", shape=revolved)["valid"],
)

# A planar face swept along a vector is the `extrude` prism (a face becomes a solid).
prism = call(call="extrude", shape=profile_face, vector=[0.0, 10.0, 0.0])["shape"]
print(
    call(call="shapeType", shape=prism)["shapeType"],
    round(call(call="volume", shape=prism)["volume"], 1),
)

# `getChildShapes` filters by an avoided ancestor, and `nullify` empties a handle.
print(
    len(call(call="getChildShapes", shape=box, kind="Face")["shapes"]),
    len(call(call="getChildShapes", shape=box, kind="Face", avoid="Solid")["shapes"]),
)
emptied = call(call="nullify", shape=box)["shape"]
print(call(call="isNull", shape=emptied)["null"])

# `findPlane` answers the plane a boundary lies in.
plane = call(call="findPlane", shape=profile_face)["plane"]
print(plane is not None, round(abs(plane["normal"][1]), 3))

# `makeShapeFromMesh` builds faces from points and facets.
mesh_shape = call(
    call="makeShapeFromMesh",
    points=[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]],
    facets=[[0, 1, 2]],
    sew=False,
)["shape"]
print(
    call(call="shapeType", shape=mesh_shape)["shapeType"],
    len(call(call="faces", shape=mesh_shape)["shapes"]),
)

# `dumpToString` is the kernel's BRepTools dump; binary BREP round-trips.
print(len(call(call="dumpToString", shape=box)["text"]) > 100)
binary = call(call="dumpsBinary", shape=box)["data"]
binary_shape = call(call="loadsBinary", data=binary)["shape"]
print(
    abs(
        call(call="volume", shape=binary_shape)["volume"]
        - call(call="volume", shape=box)["volume"]
    )
    < 1e-6
)

# Faces: the surface `surface` reported rebuilds the face, a band is the rectangle
# between its parameters, and the box's wires make faces and a shell.
face_surface = call(call="surface", shape=face)["surface"]
rebuilt = call(
    call="makeFaceOnSurface",
    surface=face_surface,
    wires=[call(call="outerWire", shape=face)["wire"]],
)["shape"]
print(call(call="shapeType", shape=rebuilt)["shapeType"], round(call(call="area", shape=rebuilt)["area"], 1))

band = call(call="makeFaceOnBand", surface=face_surface, u1=0.0, u2=10.0, v1=0.0, v2=5.0)["shape"]
print(call(call="shapeType", shape=band)["shapeType"], round(call(call="area", shape=band)["area"], 1))

face_set = call(call="makeFaces", wires=call(call="wires", shape=box)["shapes"])["shape"]
print(call(call="shapeType", shape=face_set)["shapeType"], len(call(call="faces", shape=face_set)["shapes"]))

shell = call(call="makeShellFromWires", wires=call(call="wires", shape=box)["shapes"])["shape"]
print(call(call="shapeType", shape=shell)["shapeType"], round(call(call="area", shape=shell)["area"], 1))

# Mass moments beyond `massProperties`, and the tolerance queries.
print([round(value, 1) for value in call(call="staticMoments", shape=box)["staticMoments"]])
principal = call(call="principalProperties", shape=box)["principalProperties"]
print(len(principal["moments"]), len(principal["axes"]), principal["symmetryAxis"])
matrix = call(call="inertiaMatrix", shape=box)["matrix"]
print(len(matrix), matrix[3], matrix[12], matrix[15])
print(call(call="globalTolerance", shape=box)["tolerance"] > 0.0)
print(len(call(call="toleranceIn", shape=box, minimum=0.0, maximum=1.0)["shapes"]))

# Geometry operations on one shape: sampling an edge, and a general affine transform.
sampled = call(call="edgeDiscretize", shape=edge, mode=0, value=4)["points"]
print(len(sampled), [round(value, 3) for value in sampled[0]])
print(round(call(call="edgeParameterByLength", shape=edge, length=2.5)["parameter"], 3))

split = call(call="splitEdge", shape=edge, parameters=[2.5])
pieces = split.get("shapes") or [split["shape"]]
print(len(pieces), all(call(call="shapeType", shape=piece)["shapeType"] == "Edge" for piece in pieces))

one_face_shell = call(call="makeShell", faces=[face])["shape"]
print(len(call(call="shellFreeEdges", shape=one_face_shell)["shapes"]))

doubled = call(
    call="generalTransform",
    shape=box,
    matrix=[2.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0],
)["shape"]
print(round(call(call="volume", shape=doubled)["volume"], 1))

hollowed = call(call="removeInternalWires", shape=face)
print(hollowed["removed"], round(call(call="area", shape=hollowed["shape"])["area"], 1))

projected = call(call="project", shape=face, tools=call(call="edges", shape=face)["shapes"])["shape"]
print(call(call="shapeType", shape=projected)["shapeType"] is not None)

print(call(call="continuity", shape=box, first="Edge1", second="Edge2")["continuity"] is not None)

print(call(call="release", shape=box)["released"])

# A refusal is a response: an unknown handle and an unknown verb both answer `false`.
print(json.loads(Part.call('{"call": "volume", "shape": {"$": "shape", "id": 999999}}'))["ok"])
print(json.loads(Part.call('{"call": "nope"}'))["ok"])
