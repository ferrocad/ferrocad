"""The geometry doorway, run under both engines with the same expected output.

A box is built, measured, meshed, assigned to a document object's `Shape`, and read
back as the same handle; then a cylinder, a release, and two refusals. The answers
come from `ferrocad_part::geometry` and `ferrocad_core::ops` on both sides, so a
shared Python `Part` class can rely on them.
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

cylinder = call(call="makeCylinder", radius=10.0, height=20.0)["shape"]
print(round(call(call="volume", shape=cylinder)["volume"], 1))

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
print(read_back["$"], read_back["id"] == box["id"])
print(round(call(call="volume", shape=read_back)["volume"], 3))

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

print(call(call="release", shape=box)["released"])

# A refusal is a response: an unknown handle and an unknown verb both answer `false`.
print(json.loads(Part.call('{"call": "volume", "shape": {"$": "shape", "id": 999999}}'))["ok"])
print(json.loads(Part.call('{"call": "nope"}'))["ok"])
