"""Bearing bracket — hybrid Sketcher (constrained 2D) + Part (3D) model.

Runs headless with `ferrocadcmd` today without requiring PartDesign::Body,
Pad/Pocket, or Sketch AttachmentSupport::

    ./ferrocadcmd examples/bearing_bracket.py

All 2D profiles are solved by the Sketcher constraint solver on the XY plane,
then oriented and extruded via Part to produce a single connected solid.
All values are millimetres.
"""

import math
import os

import FreeCAD as App
import Part
import Sketcher

# --- base plate -------------------------------------------------------------
BASE_SIZE = 100.0
BASE_THICKNESS = 8.0
CORNER_RADIUS = 10.0
BASE_TOP_CHAMFER = 0.8

BOLT_HOLE_RADIUS = 4.5
BOLT_HOLE_CHAMFER = 0.8
BOLT_HOLE_OFFSET = 36.0

# --- raised bearing boss, centered on plate, axis along +X ------------------
BOSS_RADIUS = 20.0
BOSS_LENGTH = 46.0
BOSS_CENTER_Z = BASE_THICKNESS + 20.0

BORE_RADIUS = 11.5
BORE_CHAMFER = 2.8

# --- tangent gusset on -Y (and optionally mirrored to +Y) -------------------
RIB_THICKNESS = 6.5
RIB_FOOT_Y = 36.0
MIRROR_GUSSET = True

OUT_DIR = os.path.abspath(
    os.path.join(os.path.dirname(__file__), "..", "target", "bearing_bracket")
)


def _xy_to_yz(shape):
    """Map sketch (u, v, w) on XY to global (x=w, y=u, z=v) on YZ."""
    out = shape.copy()
    out.rotate(App.Vector(0, 0, 0), App.Vector(1, 0, 0), 90.0)
    out.rotate(App.Vector(0, 0, 0), App.Vector(0, 0, 1), 90.0)
    return out


def _extrude_sketch(sketch, length, midplane=False, to_yz=False):
    """Build faces from a solved sketch's closed wires and extrude along +Z."""
    solids = []
    for wire in sketch.Shape.Wires:
        face = Part.Face(wire)
        solid = face.extrude(App.Vector(0, 0, length))
        if midplane:
            solid.translate(App.Vector(0, 0, -length / 2.0))
        if to_yz:
            solid = _xy_to_yz(solid)
        solids.append(solid)
    if len(solids) == 1:
        return solids[0]
    return Part.makeCompound(solids)


def _vertical_edges(shape, height):
    return [
        e
        for e in shape.Edges
        if e.BoundBox.ZLength > height * 0.9
        and e.BoundBox.XLength < 1e-6
        and e.BoundBox.YLength < 1e-6
    ]


def _edges_at_z(shape, z):
    return [
        e
        for e in shape.Edges
        if abs(e.BoundBox.ZMin - z) < 1e-4 and e.BoundBox.ZLength < 1e-4
    ]


def _circle_edges(shape, radius, z=None):
    edges = []
    for e in shape.Edges:
        try:
            curve = e.Curve
        except Exception:
            continue
        if not isinstance(curve, Part.Circle) or abs(curve.Radius - radius) > 1e-3:
            continue
        if z is not None:
            bb = e.BoundBox
            if abs(bb.ZMin - z) > 1e-4 or bb.ZLength > 1e-4:
                continue
        edges.append(e)
    return edges


def make_base_plate_sketch(doc):
    """Centered square sketch constrained by symmetry and width/height."""
    sk = doc.addObject("Sketcher::SketchObject", "BasePlateSketch")
    h = BASE_SIZE / 2.0
    p0 = App.Vector(-h, -h, 0)
    p1 = App.Vector(h, -h, 0)
    p2 = App.Vector(h, h, 0)
    p3 = App.Vector(-h, h, 0)

    sk.addGeometry(Part.LineSegment(p0, p1), False)  # 0: bottom
    sk.addGeometry(Part.LineSegment(p1, p2), False)  # 1: right
    sk.addGeometry(Part.LineSegment(p2, p3), False)  # 2: top
    sk.addGeometry(Part.LineSegment(p3, p0), False)  # 3: left

    sk.addConstraint([
        Sketcher.Constraint("Coincident", 0, 2, 1, 1),
        Sketcher.Constraint("Coincident", 1, 2, 2, 1),
        Sketcher.Constraint("Coincident", 2, 2, 3, 1),
        Sketcher.Constraint("Coincident", 3, 2, 0, 1),
        Sketcher.Constraint("Horizontal", 0),
        Sketcher.Constraint("Horizontal", 2),
        Sketcher.Constraint("Vertical", 1),
        Sketcher.Constraint("Vertical", 3),
        # 3-point Symmetric uses keyword refs; FerroCAD's positional form only accepts 1-4 ids.
        Sketcher.Constraint("Symmetric", First=0, FirstPos=1, Second=2, SecondPos=1, Third=-1, ThirdPos=1),
        # FerroCAD's DistanceX/Y solve (first - second = value).
        Sketcher.Constraint("DistanceX", 0, 2, 0, 1, BASE_SIZE),
        Sketcher.Constraint("DistanceY", 1, 2, 1, 1, BASE_SIZE),
    ])
    return sk


def make_bolt_holes_sketch(doc):
    """Four symmetric mounting holes constrained by Equal + Symmetric."""
    sk = doc.addObject("Sketcher::SketchObject", "BoltHolesSketch")
    d = BOLT_HOLE_OFFSET
    r = BOLT_HOLE_RADIUS
    z_axis = App.Vector(0, 0, 1)

    sk.addGeometry(Part.Circle(App.Vector(-d, -d, 0), z_axis, r), False)  # 0: BL
    sk.addGeometry(Part.Circle(App.Vector(d, -d, 0), z_axis, r), False)   # 1: BR
    sk.addGeometry(Part.Circle(App.Vector(d, d, 0), z_axis, r), False)    # 2: TR
    sk.addGeometry(Part.Circle(App.Vector(-d, d, 0), z_axis, r), False)   # 3: TL

    sk.addConstraint([
        Sketcher.Constraint("Equal", 0, 1),
        Sketcher.Constraint("Equal", 1, 2),
        Sketcher.Constraint("Equal", 2, 3),
        Sketcher.Constraint("Radius", 0, r),
        # Opposite centres symmetric about the origin (point symmetry, 6-id form
        # spelled with keyword refs because the positional parser caps at 4 ids).
        Sketcher.Constraint("Symmetric", First=0, FirstPos=3, Second=2, SecondPos=3, Third=-1, ThirdPos=1),
        Sketcher.Constraint("Symmetric", First=1, FirstPos=3, Second=3, SecondPos=3, Third=-1, ThirdPos=1),
        # Fix TR (+d, +d) and BR (+d, -d) with FerroCAD's (first - second = value).
        Sketcher.Constraint("DistanceX", 2, 3, -1, 1, d),
        Sketcher.Constraint("DistanceY", 2, 3, -1, 1, d),
        Sketcher.Constraint("DistanceX", 1, 3, -1, 1, d),
        Sketcher.Constraint("DistanceY", -1, 1, 1, 3, d),
    ])
    return sk


def make_boss_sketch(doc):
    """Tombstone/arch profile (sketch X -> global Y, sketch Y -> global Z)."""
    sk = doc.addObject("Sketcher::SketchObject", "BossSketch")
    r = BOSS_RADIUS
    zc = BOSS_CENTER_Z

    sk.addGeometry(Part.LineSegment(App.Vector(-r, 0, 0), App.Vector(r, 0, 0)), False)    # 0: bottom
    sk.addGeometry(Part.LineSegment(App.Vector(r, 0, 0), App.Vector(r, zc, 0)), False)    # 1: right
    sk.addGeometry(
        Part.ArcOfCircle(Part.Circle(App.Vector(0, zc, 0), App.Vector(0, 0, 1), r), 0.0, math.pi),
        False,
    )                                                                                      # 2: top arc
    sk.addGeometry(Part.LineSegment(App.Vector(-r, zc, 0), App.Vector(-r, 0, 0)), False)  # 3: left

    sk.addConstraint([
        Sketcher.Constraint("Coincident", 0, 2, 1, 1),
        Sketcher.Constraint("Coincident", 1, 2, 2, 1),
        Sketcher.Constraint("Coincident", 2, 2, 3, 1),
        Sketcher.Constraint("Coincident", 3, 2, 0, 1),
        Sketcher.Constraint("Horizontal", 0),
        Sketcher.Constraint("Vertical", 1),
        Sketcher.Constraint("Vertical", 3),
        Sketcher.Constraint("Tangent", 1, 2, 2, 1),
        Sketcher.Constraint("Tangent", 3, 1, 2, 2),
        Sketcher.Constraint("PointOnObject", First=0, FirstPos=1, Second=-1),
        Sketcher.Constraint("PointOnObject", First=2, FirstPos=3, Second=-2),
        Sketcher.Constraint("Radius", 2, r),
        Sketcher.Constraint("DistanceY", 2, 3, -1, 1, zc),
    ])
    return sk


def make_gusset_sketch(doc):
    """Tangent-constrained gusset (sketch X -> global Y, sketch Y -> global Z)."""
    sk = doc.addObject("Sketcher::SketchObject", "GussetSketch")
    r = BOSS_RADIUS - 0.3  # avoids zero-angle grazing seam on the cylinder
    zc = BOSS_CENTER_Z
    zb = BASE_THICKNESS - 1.0  # embed 1 mm into plate for clean boolean fuse
    yf = -abs(RIB_FOOT_Y)

    # Seed the initial tangent point on the upper branch so the solver picks it.
    dy = yf
    dz = zb - zc
    dist = math.hypot(dy, dz)
    theta = math.atan2(dz, dy) - math.acos(r / dist)
    yt = r * math.cos(theta)
    zt = zc + r * math.sin(theta)

    # 0: construction circle slightly inset from the boss outer cylinder
    sk.addGeometry(Part.Circle(App.Vector(0, zc, 0), App.Vector(0, 0, 1), r), True)
    # 1..4: closed gusset loop
    sk.addGeometry(Part.LineSegment(App.Vector(yf, zb, 0), App.Vector(yt, zt, 0)), False)  # 1: slope
    sk.addGeometry(Part.LineSegment(App.Vector(yt, zt, 0), App.Vector(0, zc, 0)), False)   # 2: radial
    sk.addGeometry(Part.LineSegment(App.Vector(0, zc, 0), App.Vector(0, zb, 0)), False)    # 3: vertical
    sk.addGeometry(Part.LineSegment(App.Vector(0, zb, 0), App.Vector(yf, zb, 0)), False)   # 4: bottom

    sk.addConstraint([
        Sketcher.Constraint("PointOnObject", First=0, FirstPos=3, Second=-2),
        Sketcher.Constraint("DistanceY", 0, 3, -1, 1, zc),
        Sketcher.Constraint("Radius", 0, r),
        Sketcher.Constraint("Coincident", 1, 2, 2, 1),
        Sketcher.Constraint("Coincident", 2, 2, 3, 1),
        Sketcher.Constraint("Coincident", 3, 2, 4, 1),
        Sketcher.Constraint("Coincident", 4, 2, 1, 1),
        Sketcher.Constraint("Coincident", 2, 2, 0, 3),
        Sketcher.Constraint("PointOnObject", First=1, FirstPos=2, Second=0),
        Sketcher.Constraint("Tangent", 1, 0),
        Sketcher.Constraint("Vertical", 3),
        Sketcher.Constraint("Horizontal", 4),
        Sketcher.Constraint("DistanceY", 4, 1, -1, 1, zb),
        Sketcher.Constraint("DistanceX", 4, 1, 4, 2, abs(RIB_FOOT_Y)),
    ])
    return sk


def make_bore_sketch(doc):
    """Centered bore circle (sketch X -> global Y, sketch Y -> global Z)."""
    sk = doc.addObject("Sketcher::SketchObject", "BoreSketch")
    sk.addGeometry(
        Part.Circle(App.Vector(0, BOSS_CENTER_Z, 0), App.Vector(0, 0, 1), BORE_RADIUS),
        False,
    )
    sk.addConstraint([
        Sketcher.Constraint("PointOnObject", First=0, FirstPos=3, Second=-2),
        Sketcher.Constraint("DistanceY", 0, 3, -1, 1, BOSS_CENTER_Z),
        Sketcher.Constraint("Radius", 0, BORE_RADIUS),
    ])
    return sk


def build_bracket(doc):
    sk_plate = make_base_plate_sketch(doc)
    sk_holes = make_bolt_holes_sketch(doc)
    sk_boss = make_boss_sketch(doc)
    sk_gusset = make_gusset_sketch(doc)
    sk_bore = make_bore_sketch(doc)

    # Solve all sketches and generate their 2D shapes.
    doc.recompute()

    # 1. Base plate: extrude, fillet corners, bevel top perimeter, cut + chamfer holes.
    plate = _extrude_sketch(sk_plate, BASE_THICKNESS)
    plate = plate.makeFillet(CORNER_RADIUS, _vertical_edges(plate, BASE_THICKNESS))
    top_perimeter = _edges_at_z(plate, BASE_THICKNESS)
    if top_perimeter:
        plate = plate.makeChamfer(BASE_TOP_CHAMFER, top_perimeter)

    holes = _extrude_sketch(sk_holes, BASE_THICKNESS + 2.0)
    holes.translate(App.Vector(0, 0, -1.0))
    plate = plate.cut(holes)

    top_rims = _circle_edges(plate, BOLT_HOLE_RADIUS, z=BASE_THICKNESS)
    if top_rims:
        plate = plate.makeChamfer(BOLT_HOLE_CHAMFER, top_rims)

    # 2. Boss + tangent gusset(s).
    boss = _extrude_sketch(sk_boss, BOSS_LENGTH, midplane=True, to_yz=True)
    gusset = _extrude_sketch(sk_gusset, RIB_THICKNESS, midplane=True, to_yz=True)

    body = plate.fuse(boss).fuse(gusset)
    if MIRROR_GUSSET:
        gusset_mirror = gusset.mirror(App.Vector(0, 0, 0), App.Vector(0, 1, 0))
        body = body.fuse(gusset_mirror)

    # 3. Bore cut + chamfer.
    bore = _extrude_sketch(sk_bore, BOSS_LENGTH + 4.0, midplane=True, to_yz=True)
    body = body.cut(bore)

    bore_edges = _circle_edges(body, BORE_RADIUS)
    if bore_edges:
        body = body.makeChamfer(BORE_CHAMFER, bore_edges)

    solids = body.Solids
    return solids[0] if len(solids) == 1 else body


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    doc = App.newDocument("BearingBracket")
    body = build_bracket(doc)

    bracket = doc.addObject("Part::Feature", "Bracket")
    bracket.Shape = body
    doc.recompute()

    fcstd = os.path.join(OUT_DIR, "bearing_bracket.FCStd")
    step = os.path.join(OUT_DIR, "bearing_bracket.step")
    stl = os.path.join(OUT_DIR, "bearing_bracket.stl")

    doc.saveAs(fcstd)
    body.exportStep(step)
    body.exportStl(stl)

    bbox = body.BoundBox
    print(
        "bearing_bracket:",
        f"{len(body.Solids)} solid,",
        f"{len(body.Faces)} faces,",
        f"volume {body.Volume:.1f} mm^3,",
        f"bbox {bbox.XLength:.1f} x {bbox.YLength:.1f} x {bbox.ZLength:.1f} mm,",
        f"valid={body.isValid()}",
    )
    print("saved", fcstd)
    print("saved", step)
    print("saved", stl)


if __name__ == "__main__":
    main()
