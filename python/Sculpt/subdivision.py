"""Catmull-Clark subdivision of a polygon cage.

The cage is what the Sculpt workbench edits: a list of points and a list of
polygons over them (quads in the SubD layout, but any polygon is accepted). One
`catmull_clark` call is one refinement: every face becomes one quad per corner,
so a quad cage stays a quad cage.

The rules are the standard ones, including the boundary rules, because a cage is
routinely left open while it is being built:

* a face point is the centroid of its face;
* an interior edge point averages its two endpoints and the two adjacent face
  points, a boundary edge point is its midpoint;
* an interior vertex with valence ``n`` moves to ``(F + 2R + (n - 3)P) / n``
  (``F`` the average of the adjacent face points, ``R`` the average of the
  adjacent edge midpoints);
* a boundary vertex with one incident face, or with a boundary fan that is not a
  single chain, is a **corner** and stays put — that is what keeps an open
  cage's outline where the user put it;
* any other boundary vertex (two boundary edges, two or more faces) follows the
  ``(P_prev + 6P + P_next) / 8`` curve rule.

An edge used by more than two faces is treated as a boundary, so a non-manifold
cage refines without tearing instead of failing.

``fullness`` (``0..1``) is the fraction of the way from the smooth Catmull-Clark
surface to the cage's piecewise-linear surface. ``subdivide`` builds both endpoints
(same topology and point order) and lerps each vertex, so ``0.5`` is literally
halfway; ``catmull_clark`` is the per-pass rule that makes the cage endpoint by pulling
each point back toward its pre-refinement vertex or edge midpoint. It is the coarse
dial for how much of the cage the surface fills — supporting loops, crease weights and
vertex distribution are the construction-level controls.

The output point order is stable and is part of the contract — original points
first (moved), then one point per face in face order, then one per edge in
first-seen order — because the patch builder and the preview read it by index.
"""

import FreeCAD


def cage_quads(flat):
    """The cage's faces from a flat ``CageFaces`` integer list.

    The SubD workbench stores four indices per face; this accepts any flat
    multiple-of-four list and rejects anything else.
    """
    flat = list(flat)
    if len(flat) % 4:
        raise ValueError("CageFaces holds four indices per face")
    return [tuple(flat[i:i + 4]) for i in range(0, len(flat), 4)]


def catmull_clark(points, faces, fullness=0.0):
    """One Catmull-Clark refinement of ``(points, faces)``.

    Returns ``(points, quads)``. The input is not modified. ``fullness`` in
    ``0..1`` pulls the surface back toward the cage: ``0`` is the standard
    Catmull-Clark rule, and ``1`` reproduces the cage's piecewise-linear surface.
    Every point the pass keeps or inserts is blended toward its pre-pass position
    (the vertex, or the edge midpoint), not only the vertices already in the cage;
    otherwise the inserted edge points still sag and a full box cage comes out
    pinched along its edges instead of flat.
    """
    points = [FreeCAD.Vector(point) for point in points]
    faces = [tuple(face) for face in faces]
    if not faces:
        return points, []
    for face in faces:
        if len(face) < 3:
            raise ValueError("a cage face needs at least three corners")
        for index in face:
            if index < 0 or index >= len(points):
                raise ValueError("a cage face references a missing point")

    face_points = []
    for face in faces:
        total = FreeCAD.Vector()
        for index in face:
            total += points[index]
        face_points.append(total * (1.0 / len(face)))

    # Undirected edge -> the faces that use it, and its output index.
    edges = {}
    for fi, face in enumerate(faces):
        for k, a in enumerate(face):
            b = face[(k + 1) % len(face)]
            key = (a, b) if a < b else (b, a)
            edges.setdefault(key, []).append(fi)
    edge_index = {}
    for key in edges:
        edge_index[key] = len(points) + len(faces) + len(edge_index)

    # Points, in the documented order: vertices, face points, edge points.
    new_points = list(points) + list(face_points)
    for key, adjacent in edges.items():
        a, b = key
        midpoint = (points[a] + points[b]) * 0.5
        if len(adjacent) == 2:
            midpoint = (
                midpoint + (face_points[adjacent[0]] + face_points[adjacent[1]]) * 0.5
            ) * 0.5
        new_points.append(midpoint)

    incident_faces = [[] for _ in points]
    incident_edges = [[] for _ in points]
    for fi, face in enumerate(faces):
        for index in face:
            incident_faces[index].append(fi)
    for key in edges:
        incident_edges[key[0]].append(key)
        incident_edges[key[1]].append(key)

    for vi, point in enumerate(points):
        on_boundary = [key for key in incident_edges[vi] if len(edges[key]) != 2]
        if on_boundary:
            # A boundary vertex with a single incident face (the corner of an open
            # patch) or with a fan that is not one chain is a corner: keeping it
            # fixed is what holds an open cage's outline. The rest smooth along
            # the boundary with the (1, 6, 1)/8 curve rule.
            if len(on_boundary) == 2 and len(incident_faces[vi]) > 1:
                neighbours = [key[0] if key[1] == vi else key[1] for key in on_boundary]
                new_points[vi] = (
                    points[neighbours[0]] + points[neighbours[1]] + point * 6.0
                ) * 0.125
            continue
        else:
            valence = len(incident_faces[vi])
            if valence == 0:
                continue
            face_average = FreeCAD.Vector()
            for fi in incident_faces[vi]:
                face_average += face_points[fi]
            face_average *= 1.0 / valence
            edge_average = FreeCAD.Vector()
            for key in incident_edges[vi]:
                edge_average += (points[key[0]] + points[key[1]]) * 0.5
            edge_average *= 1.0 / len(incident_edges[vi])
            new_points[vi] = (
                face_average + edge_average * 2.0 + point * (valence - 3.0)
            ) * (1.0 / valence)

    # Fullness is the cage's pull on the whole surface. Every point this pass
    # keeps or inserts is blended toward its pre-pass position: a vertex toward
    # its cage point, and an inserted edge point toward the cage edge's midpoint.
    # Blending only the pre-existing vertices leaves the edge points at the
    # smoothed (inward) position, so a box cage at fullness 1 is pinched along
    # all twelve edges; blending the edge points too makes ``1`` the flat cage.
    # A corner or an isolated point already keeps its position, so blending it is
    # a no-op. The face points are already the face centroids, which lie on the
    # cage face, so they need no blend.
    weight = min(max(float(fullness), 0.0), 1.0)
    if weight:
        pull = 1.0 - weight
        for vi, point in enumerate(points):
            new_points[vi] = point + (new_points[vi] - point) * pull
        for key, index in edge_index.items():
            first, second = key
            midpoint = (points[first] + points[second]) * 0.5
            new_points[index] = midpoint + (new_points[index] - midpoint) * pull

    quads = []
    for fi, face in enumerate(faces):
        count = len(face)
        for k, corner in enumerate(face):
            previous = face[(k - 1) % count]
            following = face[(k + 1) % count]
            before = edge_index[
                (previous, corner) if previous < corner else (corner, previous)
            ]
            after = edge_index[
                (corner, following) if corner < following else (following, corner)
            ]
            quads.append((corner, after, len(points) + fi, before))
    return new_points, quads


def subdivide(points, faces, levels=1, fullness=0.0):
    """Catmull-Clark ``levels`` times, returning ``(points, quads)``.

    ``fullness`` is the fraction of the distance from the smooth mesh to the
    cage-surface mesh, per vertex: the two endpoints are refined independently
    (``catmull_clark`` at ``0`` and ``1``, which share one topology and point
    order) and the result is their per-vertex lerp. Applying the pull inside each
    refinement pass instead compounds it across levels, so ``0.5`` was not the
    halfway point — this is the literal "percentage of the way to the cage".
    """
    weight = min(max(float(fullness), 0.0), 1.0)
    levels = int(levels)
    if levels <= 0:
        return points, faces
    if weight <= 0.0:
        for _ in range(levels):
            points, faces = catmull_clark(points, faces, 0.0)
        return points, faces
    if weight >= 1.0:
        for _ in range(levels):
            points, faces = catmull_clark(points, faces, 1.0)
        return points, faces

    smooth, cage = points, points
    current = faces
    for _ in range(levels):
        smooth, refined = catmull_clark(smooth, current, 0.0)
        cage, _ = catmull_clark(cage, current, 1.0)
        current = refined
    blended = [a + (b - a) * weight for a, b in zip(smooth, cage)]
    return blended, current


def triangles(quads):
    """Two triangles per quad, for a ``Mesh.Mesh`` preview."""
    result = []
    for a, b, c, d in quads:
        result.append((a, b, c))
        result.append((a, c, d))
    return result
