"""The geometry doorway, run under both engines with the same expected output.

A box is built from parameters, measured, meshed and released. The answers come
from `ferrocad_part::geometry` on both sides, so this is the gate that a shared
Python `Part` class will sit on: a verb that only one engine gets is a red test.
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

print(call(call="release", shape=box)["released"])

# A refusal is a response: an unknown handle and an unknown verb both answer `false`.
print(json.loads(Part.call('{"call": "volume", "shape": {"$": "shape", "id": 999999}}'))["ok"])
print(json.loads(Part.call('{"call": "nope"}'))["ok"])
