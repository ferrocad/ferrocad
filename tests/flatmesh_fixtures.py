"""Geometry helpers shared by the ``flatmesh`` tests.

The base tests (``test_flatmesh``) and the workbenches tests
(``test_flatmesh_part``) both measure the unwrapper's output, so the four small
measures live here rather than in one of them. The runner's contract
(``contracts/extension-sets.json``) only classifies ``test_*.py`` files, so a
helper module is not a suite.
"""

from __future__ import annotations


def flat_triangle_area(unwrapper):
    """The area of the flat triangles, so a folding overlap would double-count."""
    total = 0.0
    for a, b, c in unwrapper.tris:
        ax, ay = unwrapper.ze_nodes[a][:2]
        bx, by = unwrapper.ze_nodes[b][:2]
        cx, cy = unwrapper.ze_nodes[c][:2]
        total += abs((bx - ax) * (cy - ay) - (by - ay) * (cx - ax)) / 2.0
    return total


def loop_area(loop):
    return abs(
        sum(
            loop[i][0] * loop[i + 1][1] - loop[i + 1][0] * loop[i][1]
            for i in range(len(loop) - 1)
        )
    ) / 2.0


def boundary_edges(unwrapper):
    """Undirected triangle edges that appear exactly once, by node index."""
    counts = {}
    for triangle in unwrapper.tris:
        for k in range(3):
            a, b = triangle[k], triangle[(k + 1) % 3]
            key = (a, b) if a < b else (b, a)
            counts[key] = counts.get(key, 0) + 1
    return {edge for edge, count in counts.items() if count == 1}


def outline_sides(unwrapper):
    """A developable wall's two flat side lengths, independent of the frame.

    The flat sheet takes its orientation from the seed triangle, so an
    axis-aligned extent only equals the outline's sides when that seed happens
    to lie along one of them; between kernel versions the facet order can
    rotate the whole sheet.  On a cylinder wall the two straight sides are the
    longest boundary edges (the arcs are split into short chords), so measure
    those directly and take the remaining perimeter as the two arcs.

    Returns ``(short, long)``: the straight side, then the mean arc length.
    """
    loops = unwrapper.getFlatBoundaryNodes()
    if len(loops) != 1:
        raise ValueError("expected one boundary loop, got %d" % len(loops))
    loop = loops[0]
    edges = [
        ((loop[i + 1][0] - loop[i][0]) ** 2 + (loop[i + 1][1] - loop[i][1]) ** 2) ** 0.5
        for i in range(len(loop) - 1)
    ]
    straights = sorted(edges)[-2:]
    if len(straights) != 2:
        raise ValueError("expected two straight sides, got %d" % len(straights))
    arc = (sum(edges) - straights[0] - straights[1]) / 2.0
    return straights[0], arc
