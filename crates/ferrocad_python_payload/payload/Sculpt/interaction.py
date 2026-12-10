"""The cage's half of the interaction contract.

One create verb and three drags. Every one is **one transaction**, so one undo puts the
cage, its subdivision preview and the linked skin back together.

``cage`` / ``create``
    The placement tool's commit: ``W``, ``L``, ``H``, the corner and the placement
    frame's ``u``/``v``/``n``. The cage is built in that frame and becomes a new object;
    a cancelled placement writes nothing.

``cage_point`` / ``move``
    ``Point<n>`` and the point's new world position. The point is stored in the
    object's own frame, so the world position is inverted through the placement.

``cage_edge`` / ``slide``
    ``Edge<a>-<b>`` and one world **delta**. Both endpoints take the delta, so the
    edge slides rigidly; the rotation of the placement is inverted for the vector
    (a direction, not a position).

``cage_face`` / ``extrude``
    ``Face<n>`` and the new world **centroid** the handle was dragged to. The
    distance is the projection of that move onto the face normal; the face's corner
    loop is duplicated at the offset, the original face becomes the new loop, and
    four side quads join the old rim to the new one. The cage stays closed, so the
    skin stays a solid.

Returning ``None`` for every other verb matters: the facade asks its providers in
order and the first non-``None`` answer owns the commit, so the Sculpt provider must
stay out of the way of Part's dress-up, push/pull and transform.
"""

import FreeCAD

from . import DEFAULT_LEVELS, box_cage, makeCage
from .display import EDGE_PREFIX, FACE_PREFIX, POINT_PREFIX
from .objects import is_cage
from .subdivision import cage_quads

#: The create tool's manipulator id (`ferrocad_sculpt::CAGE_MANIPULATOR_ID`).
CREATE_MANIPULATOR = "cage"
#: The action that builds a cage from the tool's size and corner.
CREATE = "create"

#: The manipulator ids the grip reports (see `ferrocad_sculpt::CAGE_*_ID`).
MANIPULATOR = "cage_point"
EDGE_MANIPULATOR = "cage_edge"
FACE_MANIPULATOR = "cage_face"

#: The action each drag produces.
MOVE = "move"
SLIDE = "slide"
EXTRUDE = "extrude"


def point_index(element):
    """The cage index a ``PointN`` element names, or ``None``."""
    return _index_after(element, POINT_PREFIX)


def face_index(element):
    """The cage face a ``FaceN`` element names, or ``None``."""
    return _index_after(element, FACE_PREFIX)


def edge_indices(element):
    """The two cage indices an ``Edge<a>-<b>`` element names, or ``None``."""
    text = str(element or "")
    if not text.startswith(EDGE_PREFIX):
        return None
    try:
        first, second = text[len(EDGE_PREFIX):].split("-", 1)
        return int(first), int(second)
    except ValueError:
        return None


def _index_after(element, prefix):
    text = str(element or "")
    if not text.startswith(prefix):
        return None
    try:
        return int(text[len(prefix):])
    except ValueError:
        return None


def _vector(values):
    if len(values) < 3:
        return None
    return FreeCAD.Vector(float(values[0]), float(values[1]), float(values[2]))


def _local_delta(obj, delta):
    """A world **direction** in the object's own frame (translation excluded)."""
    inverse = obj.Placement.inverse()
    return inverse.multVec(delta) - inverse.multVec(FreeCAD.Vector(0, 0, 0))


def _transaction(document, label, build):
    """Run ``build`` in one named transaction; report instead of raising."""
    document.openTransaction(label)
    try:
        result = build()
        document.recompute()
        document.commitTransaction()
        return result
    except Exception as exc:  # noqa: BLE001 - reported, never raised at the seam
        document.abortTransaction()
        return {"ok": False, "error": str(exc)}


def interaction(obj, manipulator, action, element, values):
    """Apply a cage commit; ``None`` when the commit is another workbench's."""
    if manipulator == CREATE_MANIPULATOR and action == CREATE:
        return _create_cage(values)
    if manipulator == MANIPULATOR and action == MOVE:
        return _move_point(obj, element, values)
    if manipulator == EDGE_MANIPULATOR and action == SLIDE:
        return _slide_edge(obj, element, values)
    if manipulator == FACE_MANIPULATOR and action == EXTRUDE:
        return _extrude_face(obj, element, values)
    return None


def placement_axes(tail):
    """The unit ``u``/``v``/``n`` of a create commit, defaulting to the world frame.

    The tool always sends the active plane's frame; a hand-written script may only know
    the corner, and the world axes are what a point-only commit has always meant.
    """
    if len(tail) < 9:
        return (
            FreeCAD.Vector(1.0, 0.0, 0.0),
            FreeCAD.Vector(0.0, 1.0, 0.0),
            FreeCAD.Vector(0.0, 0.0, 1.0),
        )
    u, v, n = (
        FreeCAD.Vector(float(tail[i]), float(tail[i + 1]), float(tail[i + 2]))
        for i in (0, 3, 6)
    )
    return u, v, n


def _create_cage(values):
    """``cage`` / ``create``: the placement tool's size, corner and frame.

    ``values`` are ``w, l, h, x, y, z`` and then the frame's ``u``, ``v``, ``n`` — the
    same contract ``box``/``create`` uses, so the cage lands where the ghost showed it on
    any active plane. The eight control points are built at the origin and placed
    through the frame; the one transaction creates the cage and its preview together.
    """
    if len(values) < 6:
        return {"ok": False, "error": "a cage needs a size and a corner"}
    w, l, h, x, y, z = (float(value) for value in values[:6])
    if min(w, l) <= 0.0 or h <= 0.0:
        return {"ok": False, "error": "a cage needs a positive size"}
    document = FreeCAD.ActiveDocument
    if document is None:
        document = FreeCAD.newDocument("Unnamed")
    u, v, n = placement_axes(values[6:])
    points, faces = box_cage(w, l, h)
    corner = FreeCAD.Vector(x, y, z)
    placed = [corner + u * point.x + v * point.y + n * point.z for point in points]

    def build():
        return makeCage(document, "Cage", placed, faces, levels=DEFAULT_LEVELS)

    cage = _transaction(document, "Create Cage", build)
    if isinstance(cage, dict):
        return cage
    return {"ok": True, "feature": cage.Name}


def _move_point(obj, element, values):
    """``cage_point`` / ``move``: one control point to a world position."""
    if not is_cage(obj):
        return {"ok": False, "error": "a cage point move needs a Sculpt cage"}
    index = point_index(element)
    if index is None:
        return {"ok": False, "error": "a cage point move needs a Point<n> element"}
    world = _vector(values)
    if world is None:
        return {"ok": False, "error": "a cage point move needs x, y and z"}

    def build():
        points = list(obj.CagePoints)
        if not 0 <= index < len(points):
            raise ValueError(
                "the cage has %d point(s), so %s%d is not one"
                % (len(points), POINT_PREFIX, index)
            )
        # The grip works in world space (that is what the stage draws); the control
        # points are stored in the object's own frame.
        points[index] = obj.Placement.inverse().multVec(world)
        obj.CagePoints = points
        return points[index]

    moved = _transaction(obj.Document, "Sculpt cage point", build)
    if isinstance(moved, dict):
        return moved
    return {
        "ok": True,
        "point": index,
        "status": "moved %s%d to %.2f, %.2f, %.2f"
        % (POINT_PREFIX, index, moved.x, moved.y, moved.z),
    }


def _slide_edge(obj, element, values):
    """``cage_edge`` / ``slide``: both endpoints move by one world delta."""
    if not is_cage(obj):
        return {"ok": False, "error": "a cage edge slide needs a Sculpt cage"}
    pair = edge_indices(element)
    if pair is None:
        return {
            "ok": False,
            "error": "a cage edge slide needs an Edge<a>-<b> element",
        }
    delta = _vector(values)
    if delta is None:
        return {"ok": False, "error": "a cage edge slide needs dx, dy and dz"}
    first, second = pair
    if first == second:
        return {"ok": False, "error": "a hull edge needs two different points"}

    def build():
        points = list(obj.CagePoints)
        for index in (first, second):
            if not 0 <= index < len(points):
                raise ValueError(
                    "the cage has %d point(s), so %s%d-%d names a missing one"
                    % (len(points), EDGE_PREFIX, first, second)
                )
        local = _local_delta(obj, delta)
        points[first] = points[first] + local
        points[second] = points[second] + local
        obj.CagePoints = points
        return local

    local = _transaction(obj.Document, "Sculpt hull edge slide", build)
    if isinstance(local, dict):
        return local
    return {
        "ok": True,
        "edge": [first, second],
        "status": "slid %s%d-%d by %.2f, %.2f, %.2f"
        % (EDGE_PREFIX, first, second, delta.x, delta.y, delta.z),
    }


def _face_geometry(obj, points, face):
    """The world centroid and unit normal of a cage face (Newell's normal)."""
    world = [obj.Placement.multVec(points[index]) for index in face]
    centroid = FreeCAD.Vector(0.0, 0.0, 0.0)
    normal = FreeCAD.Vector(0.0, 0.0, 0.0)
    count = len(world)
    for slot, current in enumerate(world):
        following = world[(slot + 1) % count]
        centroid = centroid + current
        normal.x += (current.y - following.y) * (current.z + following.z)
        normal.y += (current.z - following.z) * (current.x + following.x)
        normal.z += (current.x - following.x) * (current.y + following.y)
    centroid = FreeCAD.Vector(
        centroid.x / count, centroid.y / count, centroid.z / count
    )
    length = (normal.x ** 2 + normal.y ** 2 + normal.z ** 2) ** 0.5
    if length <= 1e-12:
        return centroid, None
    return centroid, FreeCAD.Vector(normal.x / length, normal.y / length, normal.z / length)


def _extrude_face(obj, element, values):
    """``cage_face`` / ``extrude``: pull a face along its normal, adding side quads."""
    if not is_cage(obj):
        return {"ok": False, "error": "a cage face extrude needs a Sculpt cage"}
    index = face_index(element)
    if index is None:
        return {"ok": False, "error": "a cage face extrude needs a Face<n> element"}
    target = _vector(values)
    if target is None:
        return {"ok": False, "error": "a cage face extrude needs a world centroid"}

    quads = cage_quads(obj.CageFaces)
    if not 0 <= index < len(quads):
        return {
            "ok": False,
            "error": "the cage has %d face(s), so %s%d is not one"
            % (len(quads), FACE_PREFIX, index),
        }
    face = quads[index]
    points = list(obj.CagePoints)
    centroid, normal = _face_geometry(obj, points, face)
    if normal is None:
        return {"ok": False, "error": "%s%d is degenerate" % (FACE_PREFIX, index)}
    dx, dy, dz = target.x - centroid.x, target.y - centroid.y, target.z - centroid.z
    distance = dx * normal.x + dy * normal.y + dz * normal.z
    if abs(distance) <= 1e-9:
        return {
            "ok": False,
            "error": "%s%d did not move along its normal" % (FACE_PREFIX, index),
        }

    def build():
        inverse = obj.Placement.inverse()
        first_new = len(points)
        inserted = []
        for corner in face:
            world = obj.Placement.multVec(points[corner]) + normal * distance
            inserted.append(inverse.multVec(world))
        points.extend(inserted)
        loop = list(range(first_new, first_new + len(face)))
        faces = list(obj.CageFaces)
        faces[4 * index: 4 * index + 4] = loop
        # The old rim is shared with the neighbours; these quads join it to the new
        # loop, and `loop` itself replaces the original face. Winding follows the
        # face's own order, so the cage stays outward.
        for slot, corner in enumerate(face):
            following = (slot + 1) % len(face)
            faces.extend(
                [
                    corner,
                    face[following],
                    loop[following],
                    loop[slot],
                ]
            )
        obj.CagePoints = points
        obj.CageFaces = faces
        return loop

    loop = _transaction(obj.Document, "Sculpt face extrude", build)
    if isinstance(loop, dict):
        return loop
    return {
        "ok": True,
        "face": index,
        "distance": distance,
        "points": loop,
        "status": "extruded %s%d by %.2f mm" % (FACE_PREFIX, index, distance),
    }
