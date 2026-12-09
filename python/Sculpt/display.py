"""The cage's stage row: the subdivision preview plus its control points.

The stage has no notion of "a cage": it draws triangles, edges and vertices, and a
part name per primitive. This module is the bridge. For a Sculpt cage it answers
one row that carries

* the Catmull-Clark preview as the surface (part 0, no element name);
* the **control hull** as edges, also part 0, so the cage reads over the surface;
* every control point as a stage vertex whose part is named ``Point0``,
  ``Point1``, …

Every hull **edge** is published as its own segment, with its two endpoints
duplicated so the segment can carry a name of its own (``Edge<a>-<b>``), and every
cage **face** as a vertex at its centroid (``Face<n>``). That is the contract with
the cage grip (`crates/ferrocad_sculpt/src/cage.rs`): the manipulator reads the
``Point*``/``Face*`` vertices and the named hull segments, draws a handle at each,
and commits ``cage_point/move``, ``cage_edge/slide`` or ``cage_face/extrude``; the
interaction hook turns the name back into the document data.

The row is in **world** space: the object's placement is applied here, so the
handles sit on the drawn surface, and the interaction hook inverts it again.
"""

import FreeCAD

from .objects import is_cage
from .subdivision import cage_quads

#: The part-name prefix a control point carries.
POINT_PREFIX = "Point"

#: The part-name prefix a cage face handle carries.
FACE_PREFIX = "Face"

#: The part-name prefix a hull edge carries (`Edge<a>-<b>`, ascending indices).
EDGE_PREFIX = "Edge"

#: The cage's surface colour (linear RGBA): a neutral grey so the cyan grip reads.
DEFAULT_COLOR = (0.62, 0.63, 0.66, 1.0)


def control_parts(count):
    """The part names for `count` control points (`["Point0", …]`)."""
    return ["%s%d" % (POINT_PREFIX, index) for index in range(count)]


def cage_display(obj):
    """The stage row for a Sculpt cage, or ``None`` for anything else."""
    if not is_cage(obj):
        return None
    placement = obj.Placement

    # The preview: the proxy's last subdivision, in the object's frame.
    try:
        local_points, facets = obj.Mesh.Topology
    except Exception:
        local_points, facets = [], []
    positions = [
        [point.x, point.y, point.z]
        for point in (placement.multVec(point) for point in local_points)
    ]
    triangles = [index for facet in facets for index in facet]
    parts = [""]

    # The control points, one vertex each. `parts` grows as the handles are added,
    # because a segment or vertex names its part by index into it.
    control = [placement.multVec(point) for point in obj.CagePoints]
    point_base = len(positions)
    positions.extend([point.x, point.y, point.z] for point in control)
    vertices = []
    vertex_parts = []
    for index in range(len(control)):
        vertices.append(point_base + index)
        vertex_parts.append(len(parts))
        parts.append("%s%d" % (POINT_PREFIX, index))

    # The hull edges. Each edge gets its own two positions: a segment carries one
    # part id, and the control points are shared by several edges, so reusing them
    # would overwrite the edge's name with the point's.
    hull = set()
    quads = cage_quads(obj.CageFaces)
    for face in quads:
        for slot, first in enumerate(face):
            second = face[(slot + 1) % len(face)]
            hull.add((min(first, second), max(first, second)))
    edges = []
    segment_parts = []
    for first, second in sorted(hull):
        start = len(positions)
        for index in (first, second):
            point = control[index]
            positions.append([point.x, point.y, point.z])
        edges.extend([start, start + 1])
        segment_parts.append(len(parts))
        parts.append("%s%d-%d" % (EDGE_PREFIX, first, second))

    # One vertex per cage face at its centroid: the face handle. Its part name is
    # the face index, which is what the extrude commit names.
    for face_index, face in enumerate(quads):
        count = float(len(face))
        centroid = FreeCAD.Vector(
            sum(control[index].x for index in face) / count,
            sum(control[index].y for index in face) / count,
            sum(control[index].z for index in face) / count,
        )
        vertices.append(len(positions))
        vertex_parts.append(len(parts))
        parts.append("%s%d" % (FACE_PREFIX, face_index))
        positions.append([centroid.x, centroid.y, centroid.z])

    return {
        "positions": positions,
        "triangles": triangles,
        "edges": edges,
        "segment_parts": segment_parts,
        # Every control point and face handle is a topological vertex; a hull edge
        # endpoint is not, so it never becomes a hover target of its own.
        "vertices": vertices,
        "vertex_parts": vertex_parts,
        "parts": parts,
        "color": list(DEFAULT_COLOR),
        "display": "shaded_edges",
    }
