"""The shared `Mesh` / `MeshPart` surface, run under both engines with one expected output.

`python/_mesh_shared.py` is installed as `Mesh._shared` by each harness: CPython imports
it from `PYTHON_DIR`, RustPython gets the same source embedded. The module-level `Mesh`
is the desktop's native class and the browser's shared class, so the contract compares the
*numbers* the one doorway answers, not object identity.

Ordering (`Points`, `Facets`) is assembly-dependent and deliberately not printed; the
counts, the two integrals and `BoundBox` are order-free fingerprints of the same mesh.

The document round-trip uses the shared class, because that is the one that wraps a
handle: `obj.Mesh = mesh` stores the handle the class carries, exactly as
`obj.Shape = shape` does for `Part`.
"""

import FreeCAD
import Mesh
import MeshPart
import Part

shared = Mesh._shared


def rounded(value):
    return round(value, 3) + 0.0


# The shared class is the one implementation both engines run.
empty = shared.Mesh()
print(empty.CountPoints, empty.CountFacets, empty.isValid(), empty.isSolid())

box = Part.makeBox(10.0, 20.0, 30.0)

# `MeshPart.meshFromShape` is the Part -> Mesh bridge: the box's six quads become
# twelve triangles over eight welded corners, and `from_tessellation` welds them the
# same way on both engines.
mesh = shared.MeshPart.meshFromShape(box, 0.5)
print(mesh.CountPoints, mesh.CountFacets, rounded(mesh.Area), rounded(mesh.Volume))
print(mesh.isSolid(), mesh.isValid())

# The shared `Mesh(shape)` convenience runs the same bridge.
from_shape = shared.Mesh(box)
print(from_shape.CountPoints, from_shape.CountFacets, rounded(from_shape.Volume))

# Bounds are the order-free fingerprint of the point set.
bounds = mesh.BoundBox
print(
    [
        rounded(getattr(bounds, name))
        for name in ("XMin", "XMax", "YMin", "YMax", "ZMin", "ZMax")
    ]
)

# The module-level class: native on the desktop, shared in the browser. One contract,
# two implementations, the same numbers.
module_empty = Mesh.Mesh()
print(module_empty.CountPoints, module_empty.CountFacets)
module_mesh = MeshPart.meshFromShape(box, 0.5)
print(
    module_mesh.CountPoints,
    module_mesh.CountFacets,
    rounded(module_mesh.Area),
    rounded(module_mesh.Volume),
    module_mesh.isSolid(),
)

# A mesh is a property value: the document stores the handle the wrapper carries, and a
# read mints its own handle, so the two reads stay valid independently.
from FreeCAD._shared import Document

document = FreeCAD.ActiveDocument
if document is None:
    document = FreeCAD.newDocument("MeshShared")
objects = Document(document.Name)
feature = objects.getObject("MeshSharedBody")
if feature is None:
    feature = objects.addObject("Mesh::Feature", "MeshSharedBody")
feature.Mesh = mesh
stored = feature.Mesh
print(stored.CountPoints, stored.CountFacets, rounded(stored.Volume))

first = feature.Mesh
second = feature.Mesh
del first
print(second.CountFacets, second.isValid())

# A handle carries its tag, and the doorway refuses a handle whose tag is not the
# property's: a mesh is not a shape and a shape is not a mesh.
part_feature = objects.getObject("MeshSharedPart")
if part_feature is None:
    part_feature = objects.addObject("Part::Feature", "MeshSharedPart")
shared_shape = Part._shared.makeBox(1.0, 1.0, 1.0)

try:
    part_feature.Shape = mesh
except (TypeError, ValueError):
    print("refused a mesh as a shape")
else:
    print("accepted a mesh as a shape")

try:
    feature.Mesh = shared_shape
except (TypeError, ValueError):
    print("refused a shape as a mesh")
else:
    print("accepted a shape as a mesh")

# Dropping a shared mesh releases only its own handle; the document's copy and the
# other handle stay valid.
released = shared.MeshPart.meshFromShape(box, 0.5)
kept = shared.MeshPart.meshFromShape(box, 0.5)
del released
print(kept.CountFacets, kept.isValid())
