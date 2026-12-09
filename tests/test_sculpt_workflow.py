"""The Sculpt bundle end to end: cage -> Catmull-Clark -> B-rep -> Body.

`Sculpt` is the workbench the ideation note's "bundle" tier asks for: the
document model a subdivision modeller needs, with the interaction and the body
rules owned by FerroCAD rather than by an add-on. Three pieces are under test.

**The cage** — a ``Mesh::FeaturePython`` holding ``CagePoints``/``CageFaces``
with a Catmull-Clark preview in ``Mesh``. Editing a point re-runs the proxy.

**The skin** — a ``Part::FeaturePython`` linking back to the cage, subdividing
it into one bicubic patch per quad, sewing the shell and storing a solid.

**The nesting** — a ``PartDesign::Body`` takes the cage as a *support* (it is
not the body's shape), the skin as its ``BaseFeature``, and a PartDesign feature
as the ``Tip``. The role table is
``docs/developer/workbenches/sculpt.md``; the body rules are
``docs/developer/workbenches/part-shape-edits.md``.

The geometry contract this module pins: the refinement follows the standard
Catmull-Clark rules *including the boundary rules* (an open cage keeps its rim),
the skin is a single closed valid solid, and more levels converge monotonically
on the limit surface while the volume falls from the cage's box.
"""

import os
import tempfile
import unittest

import FreeCAD
import FreeCADGui
import Mesh
import Part
import Sculpt
import Sculpt.commands
from Sculpt import display as cage_display
from Sculpt import interaction as cage_interaction

V = FreeCAD.Vector


def _edges_used_once(points, quads):
    """The edges of the quad mesh that are not shared by exactly two faces."""
    uses = {}
    for a, b, c, d in quads:
        for edge in ((a, b), (b, c), (c, d), (d, a)):
            key = tuple(sorted(edge))
            uses[key] = uses.get(key, 0) + 1
    return [key for key, count in uses.items() if count != 2]


def _mesh_of(points, quads):
    return Mesh.Mesh((list(points), Sculpt.triangles(quads)))


class SculptCase(unittest.TestCase):
    def setUp(self):
        self.doc = FreeCAD.newDocument(self.id().replace(".", "_"))

    def tearDown(self):
        if FreeCAD.getDocument(self.doc.Name) is not None:
            FreeCAD.closeDocument(self.doc.Name)


class SubdivisionTests(unittest.TestCase):
    def test_a_single_quad_refines_into_four_and_keeps_its_rim(self):
        points = [V(0, 0, 0), V(10, 0, 0), V(10, 10, 0), V(0, 10, 0)]
        refined, quads = Sculpt.catmull_clark(points, [(0, 1, 2, 3)])

        # Four corners, one face point, four edge points.
        self.assertEqual(len(quads), 4)
        self.assertEqual(len(refined), 9)

        # The corners are boundary corners and stay put, and the rim is still
        # the original square: an open cage is not pulled inward.
        for corner in points:
            self.assertIn(corner, refined, "a boundary corner is not moved")
        rim = _edges_used_once(refined, quads)
        self.assertEqual(len(rim), 8, "each side is split by its new edge point")
        for a, b in rim:
            for index in (a, b):
                point = refined[index]
                self.assertEqual(point.z, 0.0)
                self.assertTrue(
                    point.x in (0.0, 10.0) or point.y in (0.0, 10.0),
                    "%s is off the original square" % (point,),
                )

        # One refinement reproduces the quad's area exactly (the face point is
        # the centroid and the edge points are midpoints).
        self.assertAlmostEqual(_mesh_of(refined, quads).Area, 100.0, places=9)
        self.assertEqual(_mesh_of(refined, quads).CountFacets, 8)

    def test_the_boundary_rules_keep_the_rim_and_smooth_the_crease(self):
        # A bent 2x1 strip: the middle column is raised, so the shared edge is a
        # crease and the four outer corners are the only fixed points.
        points = [
            V(0, 0, 0), V(10, 0, 5), V(20, 0, 0),
            V(0, 10, 0), V(10, 10, 5), V(20, 10, 0),
        ]
        quads = [(0, 1, 4, 3), (1, 2, 5, 4)]
        refined, _faces = Sculpt.catmull_clark(points, quads)
        for corner in (0, 2, 3, 5):
            self.assertIn(points[corner], refined, "a boundary corner is not moved")
        # A vertex on exactly two boundary edges follows the (1,6,1)/8 curve
        # rule, so the crease's apex drops toward its neighbours' plane.
        self.assertAlmostEqual(refined[1].x, 10.0, places=9)
        self.assertAlmostEqual(refined[1].z, 3.75, places=9)
        # A boundary edge's point is its midpoint.
        self.assertIn(V(5, 0, 2.5), refined)

    def test_a_box_cage_refines_closed_and_quad_for_quad(self):
        points, faces = Sculpt.box_cage(40, 30, 20)
        quads = Sculpt.cage_quads(faces)
        self.assertEqual(len(quads), 6)
        self.assertEqual(_edges_used_once(points, quads), [], "the cage is closed")

        vertices, faces_count = len(points), len(quads)
        for _level in range(3):
            points, quads = Sculpt.catmull_clark(points, quads)
            self.assertEqual(len(quads), faces_count * 4, "one quad per corner")
            self.assertEqual(_edges_used_once(points, quads), [], "still closed")
            # A closed quad mesh has two edges per face, so a refinement adds a
            # face point and two edge points per face.
            self.assertEqual(len(points), vertices + 3 * faces_count)
            vertices, faces_count = len(points), len(quads)

    def test_fullness_holds_the_control_points_and_fills_the_cage(self):
        points, faces = Sculpt.box_cage(40, 30, 20)
        quads = Sculpt.cage_quads(faces)
        smooth, smooth_quads = Sculpt.subdivide(points, quads, 2)
        full, full_quads = Sculpt.subdivide(points, quads, 2, fullness=1.0)

        # At 1 every control point survives the refinement; at 0 the control
        # ring is smoothed inward instead.
        for original, kept in zip(points, full[: len(points)]):
            self.assertAlmostEqual(original.x, kept.x, places=9)
            self.assertAlmostEqual(original.y, kept.y, places=9)
            self.assertAlmostEqual(original.z, kept.z, places=9)
        self.assertGreater((smooth[0] - points[0]).Length, 1e-6)

        # Fullness is a shape control, not a remesh, and the fuller surface
        # holds more volume than the Catmull-Clark one.
        self.assertEqual(len(full), len(smooth))
        self.assertEqual(len(full_quads), len(smooth_quads))
        full_volume = _mesh_of(full, full_quads).Volume
        self.assertGreater(full_volume, _mesh_of(smooth, smooth_quads).Volume)

        # At 1 the surface is the cage itself (the 40 x 30 x 20 box), so every
        # inserted edge point is pulled back onto its cage edge. Blending only the
        # pre-existing vertices would leave the edges sagging inward and the
        # volume near 14 765 instead of the box's 24 000.
        self.assertAlmostEqual(full_volume, 24_000.0, delta=1.0)
        for point in full:
            self.assertTrue(-1e-6 <= point.x <= 40.0 + 1e-6, point)
            self.assertTrue(-1e-6 <= point.y <= 30.0 + 1e-6, point)
            self.assertTrue(-1e-6 <= point.z <= 20.0 + 1e-6, point)

    def test_a_face_list_must_hold_four_indices(self):
        with self.assertRaises(ValueError):
            Sculpt.cage_quads([0, 1, 2])

    def test_a_face_cannot_reference_a_missing_point(self):
        with self.assertRaises(ValueError):
            Sculpt.catmull_clark([V(0, 0, 0), V(1, 0, 0), V(0, 1, 0)], [(0, 1, 7, 2)])


class CageObjectTests(SculptCase):
    def test_the_cage_previews_the_subdivision(self):
        points, faces = Sculpt.box_cage(40, 30, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=1)
        self.doc.recompute()

        self.assertEqual(int(cage.Levels), 1)
        self.assertEqual(cage.Mesh.CountFacets, 6 * 4 * 2, "24 quads, two triangles each")
        self.assertGreater(cage.Mesh.Volume, 0.0, "the preview is outward wound")

    def test_an_edit_reruns_the_preview(self):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=1)
        self.doc.recompute()
        before = cage.Mesh.Volume

        moved = list(cage.CagePoints)
        moved[6] = V(40, 20, 20)
        cage.CagePoints = moved
        self.doc.recompute()
        self.assertGreater(cage.Mesh.Volume, before, "the dragged corner reaches the mesh")

    def test_the_cage_fullness_reaches_the_preview(self):
        points, faces = Sculpt.box_cage(40, 30, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=2)
        self.doc.recompute()
        self.assertAlmostEqual(float(cage.Fullness), Sculpt.DEFAULT_FULLNESS, places=9)
        smooth = cage.Mesh.Volume

        cage.Fullness = 1.0
        self.doc.recompute()
        self.assertGreater(cage.Mesh.Volume, smooth, "fullness fills the preview")

    def test_the_preview_follows_the_placement(self):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=0)
        self.doc.recompute()
        cage.Placement = FreeCAD.Placement(V(100, 0, 0), FreeCAD.Rotation())
        box = cage.Mesh.BoundBox
        self.assertAlmostEqual(box.XMin, 100.0, places=6)


class EditCageCommandTests(SculptCase):
    def test_the_mode_arms_the_grip_and_offers_levels_and_fullness(self):
        points, faces = Sculpt.box_cage(40, 30, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=1)
        self.doc.recompute()
        FreeCADGui.Selection.clearSelection()
        FreeCADGui.Selection.addSelection(cage)
        try:
            command = Sculpt.commands._EditCage()
            self.assertTrue(command.IsActive())
            result = command.Activated()

            # The mode arms its own workbench hand (not the Push/Pull slot) and shows
            # the cage node.
            self.assertEqual(result["hand"], "cage")
            self.assertNotIn("slot", result, "Edit Cage does not borrow a loadout slot")
            self.assertEqual(result["select"], "Cage")
            fields = {field["name"]: field for field in result["fields"]}
            self.assertEqual(fields["Levels"]["kind"], "int")
            self.assertEqual(fields["Levels"]["value"], 1)
            self.assertEqual(fields["Fullness"]["kind"], "float")
            self.assertAlmostEqual(fields["Fullness"]["value"], 0.0)

            applied = result["on_accept"]({"Levels": 3, "Fullness": 0.5})
            self.assertEqual(int(cage.Levels), 3)
            self.assertAlmostEqual(float(cage.Fullness), 0.5)
            self.assertIn("fullness", applied["status"])
        finally:
            FreeCADGui.Selection.clearSelection()


class SkinTests(SculptCase):
    def make_box(self, levels=1):
        points, faces = Sculpt.box_cage(40, 30, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=levels)
        skin = Sculpt.makeSkin(self.doc, "Skin", cage)
        self.doc.recompute()
        return cage, skin

    def test_the_skin_sews_one_closed_valid_solid(self):
        _cage, skin = self.make_box(levels=1)
        shape = skin.Shape
        self.assertTrue(shape.isValid(), skin.getStatusString())
        self.assertTrue(shape.isClosed())
        self.assertEqual(len(shape.Solids), 1)
        self.assertEqual(len(shape.Faces), 24, "one patch per refined quad")
        # The patch skin stays inside the cage and outside nothing: its volume
        # is below the 40x30x20 box and above the level-1 preview's own volume,
        # because a bilinear patch through the quad corners bulges slightly.
        self.assertLess(shape.Volume, 40 * 30 * 20)
        self.assertGreater(shape.Volume, 8000.0)

    def test_more_levels_converge_on_the_limit_surface(self):
        points, faces = Sculpt.box_cage(40, 30, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=0)
        skin = Sculpt.makeSkin(self.doc, "Skin", cage)
        volumes = []
        for levels in (1, 2, 3):
            cage.Levels = levels
            self.doc.recompute()
            volumes.append(skin.Shape.Volume)
            self.assertTrue(skin.Shape.isValid(), "level %d is valid" % levels)
        # The limit surface is approached from above the faceted mesh and below
        # the cage; each refinement moves the volume by less than the one before.
        steps = [abs(b - a) for a, b in zip(volumes, volumes[1:])]
        self.assertTrue(volumes[0] > volumes[1] > volumes[2], volumes)
        self.assertLess(steps[1], steps[0], "the second step is smaller")
        self.assertLess(steps[1] / volumes[2], 0.06, "level 3 is close to the limit")

    def test_the_skin_follows_the_cage_placement_and_edits(self):
        cage, skin = self.make_box(levels=1)
        volume = skin.Shape.Volume

        cage.Placement = FreeCAD.Placement(V(100, 0, 0), FreeCAD.Rotation())
        self.doc.recompute()
        self.assertAlmostEqual(skin.Shape.BoundBox.XMin, 100.0, places=4)
        self.assertAlmostEqual(skin.Shape.Volume, volume, places=3)

        moved = list(cage.CagePoints)
        moved[6] = V(60, 30, 20)
        cage.CagePoints = moved
        self.doc.recompute()
        self.assertGreater(skin.Shape.Volume, volume, "a cage drag reaches the solid")

    def test_the_skin_follows_the_cages_fullness(self):
        cage, skin = self.make_box(levels=2)
        smooth = skin.Shape.Volume

        cage.Fullness = 1.0
        self.doc.recompute()
        self.assertGreater(skin.Shape.Volume, smooth, "fullness reaches the solid")
        self.assertTrue(skin.Shape.isValid(), skin.getStatusString())

    def test_the_skin_can_have_its_own_resolution(self):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=1)
        skin = Sculpt.makeSkin(self.doc, "Skin", cage, levels=2)
        self.doc.recompute()
        # 96 patches: the skin is finer than the cage's own level-1 preview.
        self.assertEqual(len(skin.Shape.Faces), 96)
        self.assertEqual(cage.Mesh.CountFacets, 48)

    def test_an_open_cage_is_reported_not_silently_solid(self):
        cage = Sculpt.makeCage(
            self.doc,
            "Open",
            [V(0, 0, 0), V(10, 0, 0), V(10, 10, 0), V(0, 10, 0)],
            [0, 1, 2, 3],
            levels=1,
        )
        skin = Sculpt.makeSkin(self.doc, "OpenSkin", cage)
        self.doc.recompute()
        self.assertFalse(skin.isValid())
        self.assertIn("not closed", skin.getStatusString())
        self.assertTrue(cage.Mesh.CountFacets > 0, "the preview still works")

    def test_a_skin_needs_a_cage(self):
        with self.assertRaises(ValueError):
            Sculpt.makeSkin(self.doc, "Skin", None)


class BodyTests(SculptCase):
    def setUp(self):
        super().setUp()
        self.points, self.faces = Sculpt.box_cage(40, 30, 20)
        self.cage = Sculpt.makeCage(self.doc, "Cage", self.points, self.faces, levels=2)
        self.skin = Sculpt.makeSkin(self.doc, "Skin", self.cage)
        self.body = self.doc.addObject("PartDesign::Body", "Body")

    def test_the_cage_supports_and_the_skin_is_the_base(self):
        roles = Sculpt.nest(self.body, self.cage, self.skin)
        self.assertEqual(roles, ["support", "base"])
        self.doc.recompute()

        self.assertEqual([member.Name for member in self.body.Group], ["Cage", "Skin"])
        self.assertIs(self.body.BaseFeature, self.skin)
        self.assertEqual(Sculpt.role_of(self.body, self.skin), "base")
        self.assertEqual(Sculpt.role_of(self.body, self.cage), "support")

    def test_the_body_shape_is_the_skin(self):
        Sculpt.nest(self.body, self.cage, self.skin)
        self.doc.recompute()
        self.assertEqual(self.body.Shape.ShapeType, "Solid")
        self.assertTrue(self.body.Shape.isValid())
        self.assertAlmostEqual(
            self.body.Shape.Volume, self.skin.Shape.Volume, places=6
        )

    def test_the_body_placement_moves_the_sculpted_solid(self):
        Sculpt.nest(self.body, self.cage, self.skin)
        self.doc.recompute()
        before = self.body.Shape.BoundBox.ZMin
        self.body.Placement = FreeCAD.Placement(V(0, 0, 50), FreeCAD.Rotation())
        self.doc.recompute()
        self.assertAlmostEqual(self.body.Shape.BoundBox.ZMin, before + 50.0, places=4)

    def test_a_second_base_is_refused(self):
        part = self.doc.addObject("Part::Feature", "Plain")
        part.Shape = Part.makeBox(1, 1, 1)
        Sculpt.nest(self.body, self.skin)
        with self.assertRaisesRegex(ValueError, "base feature"):
            self.body.addObject(part)
        with self.assertRaisesRegex(ValueError, "base feature"):
            Sculpt.nest(self.body, self.doc.addObject("Part::FeaturePython", "Other"))

    def test_a_mesh_that_is_not_a_cage_is_refused(self):
        with self.assertRaisesRegex(ValueError, "not allowed"):
            Sculpt.nest(self.body, self.doc.addObject("App::FeaturePython", "Proxy"))

    def test_a_partdesign_feature_takes_the_tip(self):
        # The role table, on its own body: a base and then a feature. The box is
        # standalone geometry (the dress-up features are the ones that chain);
        # what is under test is that the *role* moves, not the shape.
        body = self.doc.addObject("PartDesign::Body", "FeatureBody")
        base = self.doc.addObject("Part::FeaturePython", "Base")
        feature = self.doc.addObject("PartDesign::AdditiveBox", "Pad")
        self.assertEqual(Sculpt.nest(body, base), ["base"])
        self.assertEqual(Sculpt.nest(body, feature), ["tip"])
        self.doc.recompute()
        self.assertEqual(body.Tip.Name, feature.Name)
        self.assertEqual(body.BaseFeature.Name, base.Name)
        self.assertEqual(Sculpt.role_of(body, feature), "tip")
        self.assertEqual(Sculpt.role_of(body, base), "base")


class CageDisplayTests(SculptCase):
    def test_the_row_publishes_the_control_points_it_draws(self):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=1)
        self.doc.recompute()

        row = cage_display.cage_display(cage)
        self.assertIsNotNone(row)
        # Part 0 is the preview surface; the control points follow it.
        point_names = [name for name in row["parts"] if name.startswith("Point")]
        self.assertEqual(point_names, ["Point%d" % index for index in range(8)])
        point_parts = [row["parts"].index(name) for name in point_names]
        self.assertEqual(row["vertex_parts"][: len(point_names)], point_parts)
        for slot, position in enumerate(row["vertices"][: len(point_names)]):
            self.assertEqual(row["parts"][row["vertex_parts"][slot]], "Point%d" % slot)
            point = cage.CagePoints[slot]
            self.assertEqual(row["positions"][position], [point.x, point.y, point.z])
        # The preview is the surface and the hull is the edge set (12 edges, each
        # with its own two endpoints so the segment can be named).
        self.assertEqual(len(row["triangles"]), 3 * cage.Mesh.CountFacets)
        self.assertEqual(len(row["edges"]), 24)
        self.assertEqual(len(row["segment_parts"]), 12)
        self.assertEqual(row["display"], "shaded_edges")

    def test_the_row_names_every_hull_edge_and_face(self):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=1)
        self.doc.recompute()

        row = cage_display.cage_display(cage)
        edge_names = [
            row["parts"][part] for part in row["segment_parts"]
        ]
        self.assertEqual(len(edge_names), 12)
        self.assertTrue(all(name.startswith("Edge") for name in edge_names), edge_names)
        self.assertEqual(len(set(edge_names)), 12, "every hull edge is named once")
        # The six cage faces each publish a centroid as a `Face<n>` vertex.
        face_names = [name for name in row["parts"] if name.startswith("Face")]
        self.assertEqual(face_names, ["Face%d" % index for index in range(6)])
        # The top face's centroid (the box is 20 mm, at the origin).
        top = row["parts"].index("Face1")
        top_position = row["vertices"][row["vertex_parts"].index(top)]
        self.assertEqual(row["positions"][top_position], [10.0, 10.0, 20.0])

    def test_a_part_object_has_no_cage_row(self):
        part = self.doc.addObject("Part::Feature", "Plain")
        part.Shape = Part.makeBox(10, 10, 10)
        self.assertIsNone(cage_display.cage_display(part))

    def test_the_row_is_in_world_space(self):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=0)
        cage.Placement = FreeCAD.Placement(V(100, 0, 0), FreeCAD.Rotation())
        self.doc.recompute()
        row = cage_display.cage_display(cage)
        # The first control point is the box corner at the origin, now at x = 100.
        part = row["parts"].index("Point0")
        position = row["vertices"][row["vertex_parts"].index(part)]
        self.assertAlmostEqual(row["positions"][position][0], 100.0, places=6)


class CageInteractionTests(SculptCase):
    def make_bundle(self):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=1)
        skin = Sculpt.makeSkin(self.doc, "Skin", cage)
        self.doc.recompute()
        return cage, skin

    def test_a_point_move_is_one_undo_and_rebuilds_the_skin(self):
        cage, skin = self.make_bundle()
        before = skin.Shape.Volume

        result = cage_interaction.interaction(
            cage, "cage_point", "move", "Point6", [40.0, 20.0, 20.0]
        )
        self.assertTrue(result["ok"], result)
        self.assertEqual(result["point"], 6)
        self.assertGreater(skin.Shape.Volume, before, "the skin followed the cage")
        self.assertTrue(skin.Shape.isValid())

        # One transaction, so one undo puts the point and the skin back.
        self.doc.undo()
        self.doc.recompute()
        self.assertAlmostEqual(skin.Shape.Volume, before, places=6)

    def test_the_world_position_is_inverted_through_the_placement(self):
        cage, _skin = self.make_bundle()
        cage.Placement = FreeCAD.Placement(V(100, 0, 0), FreeCAD.Rotation())
        self.doc.recompute()

        result = cage_interaction.interaction(
            cage, "cage_point", "move", "Point6", [140.0, 20.0, 20.0]
        )
        self.assertTrue(result["ok"], result)
        # The stored point is local; the object's frame puts it back at 140.
        self.assertAlmostEqual(cage.CagePoints[6].x, 40.0, places=6)
        world = cage.Placement.multVec(cage.CagePoints[6])
        self.assertAlmostEqual(world.x, 140.0, places=6)

    def test_other_verbs_are_left_to_their_workbench(self):
        cage, _skin = self.make_bundle()
        self.assertIsNone(
            cage_interaction.interaction(cage, "dress_up", "fillet", "Edge1", [2.0])
        )
        self.assertIsNone(
            cage_interaction.interaction(cage, "push_pull", "extrude", "Face1", [5.0])
        )

    def test_a_hull_edge_slide_moves_both_points_in_one_undo(self):
        cage, skin = self.make_bundle()
        before = skin.Shape.Volume
        origin = [FreeCAD.Vector(point) for point in cage.CagePoints]

        result = cage_interaction.interaction(
            cage, "cage_edge", "slide", "Edge0-1", [0.0, 0.0, 5.0]
        )
        self.assertTrue(result["ok"], result)
        self.assertEqual(result["edge"], [0, 1])
        self.assertGreater(cage.CagePoints[0].z, origin[0].z)
        self.assertGreater(cage.CagePoints[1].z, origin[1].z)
        self.assertAlmostEqual(
            cage.CagePoints[1].z - cage.CagePoints[0].z,
            origin[1].z - origin[0].z,
            places=9,
            msg="the edge slid rigidly",
        )
        self.assertNotAlmostEqual(skin.Shape.Volume, before, places=6)
        self.assertTrue(skin.Shape.isValid())

        self.doc.undo()
        self.doc.recompute()
        self.assertAlmostEqual(cage.CagePoints[0].z, origin[0].z, places=9)
        self.assertAlmostEqual(cage.CagePoints[1].z, origin[1].z, places=9)
        self.assertAlmostEqual(skin.Shape.Volume, before, places=6)

    def test_a_slide_inverts_the_placement_rotation_not_its_translation(self):
        cage, _skin = self.make_bundle()
        cage.Placement = FreeCAD.Placement(
            V(100, 0, 0), FreeCAD.Rotation(V(0, 0, 1), 90)
        )
        self.doc.recompute()
        origin = [FreeCAD.Vector(point) for point in cage.CagePoints]

        result = cage_interaction.interaction(
            cage, "cage_edge", "slide", "Edge0-1", [5.0, 0.0, 0.0]
        )
        self.assertTrue(result["ok"], result)
        # A world +X direction is local -Y under a 90° turn about Z; the placement's
        # translation must not leak into the delta.
        self.assertAlmostEqual(cage.CagePoints[0].x, origin[0].x, places=9)
        self.assertAlmostEqual(cage.CagePoints[0].y, origin[0].y - 5.0, places=9)
        self.assertAlmostEqual(cage.CagePoints[1].y, origin[1].y - 5.0, places=9)

    def test_a_face_extrusion_adds_a_ring_and_rebuilds_the_skin(self):
        cage, skin = self.make_bundle()
        before = skin.Shape.Volume
        points_before = len(cage.CagePoints)
        faces_before = len(cage.CageFaces) // 4

        # Face1 is the top quad (4, 5, 6, 7); its centroid is (10, 10, 20).
        result = cage_interaction.interaction(
            cage, "cage_face", "extrude", "Face1", [10.0, 10.0, 30.0]
        )
        self.assertTrue(result["ok"], result)
        self.assertAlmostEqual(result["distance"], 10.0, places=9)
        self.assertEqual(len(result["points"]), 4)
        self.assertEqual(len(cage.CagePoints), points_before + 4)
        self.assertEqual(len(cage.CageFaces) // 4, faces_before + 4)
        for corner in result["points"]:
            self.assertAlmostEqual(cage.CagePoints[corner].z, 30.0, places=9)
        self.assertGreater(skin.Shape.Volume, before, "the skin followed the extrusion")
        self.assertTrue(skin.Shape.isValid())
        self.assertEqual(skin.Shape.ShapeType, "Solid")
        self.assertEqual(len(skin.Shape.Solids), 1)

        # One transaction: one undo removes the ring and restores the solid.
        self.doc.undo()
        self.doc.recompute()
        self.assertEqual(len(cage.CagePoints), points_before)
        self.assertEqual(len(cage.CageFaces) // 4, faces_before)
        self.assertAlmostEqual(skin.Shape.Volume, before, places=6)

    def test_a_face_drag_along_the_face_is_refused(self):
        cage, _skin = self.make_bundle()
        result = cage_interaction.interaction(
            cage, "cage_face", "extrude", "Face1", [20.0, 10.0, 20.0]
        )
        self.assertFalse(result["ok"])
        self.assertIn("normal", result["error"])

    def test_an_edge_or_face_element_must_match_its_verb(self):
        cage, _skin = self.make_bundle()
        bad_edge = cage_interaction.interaction(
            cage, "cage_edge", "slide", "Edge1", [0.0, 0.0, 1.0]
        )
        self.assertFalse(bad_edge["ok"])
        missing_edge = cage_interaction.interaction(
            cage, "cage_edge", "slide", "Edge0-99", [0.0, 0.0, 1.0]
        )
        self.assertFalse(missing_edge["ok"])
        missing_face = cage_interaction.interaction(
            cage, "cage_face", "extrude", "Face99", [0.0, 0.0, 1.0]
        )
        self.assertFalse(missing_face["ok"])
        # The point verb still refuses a face element.
        bad_point = cage_interaction.interaction(
            cage, "cage_point", "move", "Face1", [0.0, 0.0, 0.0]
        )
        self.assertFalse(bad_point["ok"])

    def test_a_bad_element_or_index_is_refused(self):
        cage, _skin = self.make_bundle()
        bad_element = cage_interaction.interaction(
            cage, "cage_point", "move", "Face1", [0.0, 0.0, 0.0]
        )
        self.assertFalse(bad_element["ok"])
        out_of_range = cage_interaction.interaction(
            cage, "cage_point", "move", "Point99", [0.0, 0.0, 0.0]
        )
        self.assertFalse(out_of_range["ok"])
        self.assertIn("Point99", out_of_range["error"])
        # A Part object is not a cage.
        part = self.doc.addObject("Part::Feature", "Plain")
        self.assertFalse(
            cage_interaction.interaction(part, "cage_point", "move", "Point0", [0.0] * 3)["ok"]
        )


class PersistenceTests(SculptCase):
    def build(self, levels=1):
        points, faces = Sculpt.box_cage(20, 20, 20)
        cage = Sculpt.makeCage(self.doc, "Cage", points, faces, levels=levels)
        skin = Sculpt.makeSkin(self.doc, "Skin", cage)
        body = self.doc.addObject("PartDesign::Body", "Body")
        Sculpt.nest(body, cage, skin)
        self.doc.recompute()
        return cage, skin, body

    def test_a_native_round_trip_restores_both_proxies(self):
        cage, skin, body = self.build(levels=1)
        cage.Fullness = 1.0
        self.doc.recompute()
        volume = body.Shape.Volume
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "sculpt.ferrocad")
            self.doc.saveAs(path)
            FreeCAD.closeDocument(self.doc.Name)

            reopened = FreeCAD.openDocument(path)
            try:
                cage = reopened.getObject("Cage")
                skin = reopened.getObject("Skin")
                self.assertEqual(type(cage.Proxy).__name__, "CageProxy")
                self.assertEqual(type(skin.Proxy).__name__, "SkinProxy")
                self.assertEqual(int(cage.Levels), 1)
                self.assertAlmostEqual(float(cage.Fullness), 1.0, places=9)
                self.assertEqual(len(cage.CagePoints), 8)

                reopened.recompute()
                # The proxies rebuilt the same solid from the restored cage.
                self.assertAlmostEqual(
                    reopened.getObject("Body").Shape.Volume, volume, places=6
                )
                self.assertEqual(
                    reopened.getObject("Body").BaseFeature.Name, "Skin"
                )
            finally:
                FreeCAD.closeDocument(reopened.Name)

    def test_attach_reinstalls_the_proxies_after_an_fcstd_load(self):
        _cage, _skin, body = self.build(levels=1)
        volume = body.Shape.Volume
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "sculpt.FCStd")
            self.doc.saveAs(path)
            FreeCAD.closeDocument(self.doc.Name)

            reopened = FreeCAD.openDocument(path)
            try:
                # `.FCStd` keeps the properties and the shapes but not the proxy
                # (the writer reports upstream's binary Python object instead of
                # inventing one), so the workbench re-attaches.
                self.assertIsNone(reopened.getObject("Cage").Proxy)
                attached = Sculpt.attach(reopened)
                self.assertEqual(sorted(attached), ["Cage", "Skin"])
                reopened.recompute()
                self.assertAlmostEqual(
                    reopened.getObject("Body").Shape.Volume, volume, places=6
                )
            finally:
                FreeCAD.closeDocument(reopened.Name)


if __name__ == "__main__":
    unittest.main()
