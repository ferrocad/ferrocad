"""App-shell script for **FerroCAD: Parametric**.

The base app's script (`ferrocad_shell`) is deliberately geometry-free: it knows the
document model and nothing about kernels. This edition links the Part workbench, so
it registers the two **module hooks** Part needs, seeds the demo solid, and offers
these commands:

* `FerroCAD.register_display_provider` — how a `Part` object is tessellated for the
  viewport;
* `FerroCAD.register_interaction_provider` — what a manipulator commit means (the edge
  dress-up arc's `dress_up` / `fillet` / `chamfer`, the face push/pull stem's
  `push_pull` / `extrude` / `pocket`, and the generic gizmo's `transform` / `apply` as
  a placement change);
* `Part_Box` — a dock command that creates a box in one transaction, the way the toy
  workbench's `Toy_MakeSlab` does;
* `Part_Polyline` — the polyline tool (a native `polyline` session from the edition's
  ``Contributions``) and the creating commit it finishes with: one transaction makes a
  parametric `Part::FeaturePython` wire and the `Part::Extrusion` that links it, so
  editing the wire's points moves the pad;
* `Sketch_Polyline` — the same tool under `sketch_polyline`: the finished drawing becomes
  a `Sketcher::SketchObject` (one segment per edge, `Coincident` at every vertex, the
  `Horizontal`/`Vertical` autoconstraints) and the `Part::Extrusion` that links the
  sketch, so the sketch can be dragged and dimensioned;
* `Sketch_Dimension` — add a driving dimension to the selected sketch edge at its
  current value; `setDatum` then resizes the profile and the pad follows;
* `Part_Fuse`, `Part_Cut`, `Part_Common` and `Part_Compound` — the selection-driven
  boolean and compound commands: one object per run, the operands hidden behind a
  boolean, and the shape work left to the object types;
* `App_SaveDatumPlane` — a view command that saves the shell's live workplane as a
  persistent `Part::DatumPlane`, so it can be picked, moved, hidden, saved and
  bound with `Set WP`.

Objects this script creates carry `DisplayMode` and `Color` dynamic properties. A
`Part::Feature` has no view provider here, so the display hook reads those properties
and falls back to the edition's original opaque grey when they are absent (an opened
`.FCStd`, or an object created outside this workbench).

The Rust half of the same contribution (the scrubber and the stem) is
`ferrocad_part_gui::fillet_manipulator` and `ferrocad_part_gui::push_pull_manipulator`,
which the edition's `main` adds to `ferrocad::base_contributions()` — the composition
that already carries the shared translate gizmo. The shell hosts both through the
generic `Manipulator` and `TransformGizmo` seams, so it never names Part.

The shell imports this module by name (the edition's `HostConfig.entry_module`), so
it must re-export every entry point the shell calls.
"""

from __future__ import annotations

import json
import math

import FreeCAD
import FreeCADGui
import FerroCAD
import FerroCADGui
import Part  # noqa: F401  (links the kernel; registers Part::Feature/Fillet/Chamfer)
import Sketcher

try:  # The reference modelling layer, when the sibling checkout is on the path.
    from simplecad.surfaces import edit as _simplecad_edit
except Exception:  # noqa: BLE001 - Part alone is enough for everything below
    _simplecad_edit = None

# The shell's data functions (`bootstrap`, `model_tree`, `properties`,
# `set_property`, `evaluate`, `stage_meshes`, `interaction`, ...).
from ferrocad_shell import *  # noqa: F401,F403
from ferrocad_shell import _sample_document
# `import *` skips the underscore-prefixed entry points, but the host reaches these two
# by name on the entry module (`PythonHost::set_setting` / `on_document_event`). The
# browser imports a settings file into the *host* store, so `_seed_setting` is how it
# reaches `FreeCAD.ParamGet`; without it an edition booted from `?settings_file=` draws
# the built-in defaults and the first view mirror writes them back. `_dispatch_event`
# delivers a mod's document events.
from ferrocad_shell import _dispatch_event, _seed_setting  # noqa: F401
from ferrocad_shell import bootstrap as _base_bootstrap

DEFAULT_LENGTH = 20.0
DEFAULT_WIDTH = 20.0
DEFAULT_HEIGHT = 20.0
#: The extrusion height a finished polyline gets (mm); editable on the wire's
#: ``Thickness`` property.
DEFAULT_WIRE_THICKNESS = 10.0
# RGBA in the 0..1 range; alpha is unused. This is the opaque CAD grey the edition
# has always given Part objects, now also the default of their `Color` property.
#
# The renderer treats this as **linear** albedo and writes to an sRGB target, so a
# light linear value encodes to near-white on screen. The old (0.66, 0.72, 0.80)
# was 0.87 sRGB once lit; this mid tone stays a readable steel grey.
DEFAULT_COLOR = (0.30, 0.34, 0.40, 1.0)

_DISPLAY_MODES = ("Shaded", "ShadedWithEdges", "Wireframe")
_DISPLAY_KEYS = {
    "Shaded": "shaded",
    "ShadedWithEdges": "shaded_edges",
    "Wireframe": "wireframe",
}


def _display_mesh(obj):
    """Tessellate a shape-bearing object (the Part display hook)."""
    # An invisible object is not drawn, the same as upstream's view provider. This is
    # what keeps a push/pull's intermediate `Part::Extrusion` out of the stage: the
    # boolean result is the visible solid, and the prism it was built from is hidden.
    try:
        if not obj.Visibility:
            return None
    except Exception:
        pass
    shape = getattr(obj, "Shape", None)
    if shape is None:
        return None
    try:
        if shape.isNull():
            return None
        # The stored geometry is already in world coordinates: FreeCAD applies a
        # `Part::Feature` placement when the shape is assigned (and this tree re-bakes
        # it in the feature sync), so the positions are used as given. Applying the
        # object placement again would move every object a second time.
        # `Part.DISPLAY_DEFLECTION`, not `Shape.mesh`'s own default: the memo behind
        # the mesh holds one entry per shape, and the host meshes the document at this
        # deflection — different numbers would evict each other's entry and re-mesh.
        mesh = shape.mesh(deflection=Part.DISPLAY_DEFLECTION, binary=True)
        placement = getattr(obj, "Placement", None)
        # The object's own origin (the placement's base point). The triad hugs it — an
        # origin indicator — and a rotate pivot turns about it.
        if placement is not None:
            base = placement.Base
            mesh["origin"] = (base.x, base.y, base.z)
        # `DisplayMode` and `Color` are dynamic properties this workbench adds. An
        # opened `.FCStd` or a `Part::Feature` created elsewhere may not have them,
        # so fall back to the opaque grey surface with its edges.
        colors = getattr(obj, "Color", None)
        mesh["color"] = list(colors[0]) if colors else list(DEFAULT_COLOR)
        mode = str(getattr(obj, "DisplayMode", "") or "")
        mesh["display"] = _DISPLAY_KEYS.get(mode, "shaded_edges")
        # A datum plane is a bounded translucent card, not a solid face. `glass`
        # is the display hook's opt-in (the host's DisplaySync picks the blended
        # pass); every other Part object keeps its opaque surface.
        if str(getattr(obj, "TypeId", "") or "") == "Part::DatumPlane":
            mesh["display"] = "glass"
        return mesh
    except Exception:
        return None


def _face_normal(obj, element):
    """The outward unit normal of a face, in the shape's **local** frame.

    The viewport's ``SelectionAnchor.normal`` is world-space, and so is the shape's own
    mesh (the placement is baked when the shape is assigned). ``Part::Extrusion`` works
    in the same coordinates, so the normal is read straight off the shape's mesh.

    The kernel duplicates vertices per face and tags each triangle with its part id, so
    the named face is exactly the triangles whose part id matches; their area-weighted
    cross-product sum is the outward normal. ``None`` when the element is absent or the
    triangles cancel (a non-planar face).
    """
    shape = getattr(obj, "Shape", None)
    if shape is None or shape.isNull():
        return None
    mesh = shape.mesh()
    parts = list(mesh.get("parts") or ())
    try:
        face = parts.index(element)
    except ValueError:
        return None
    positions = mesh.get("positions") or ()
    triangles = mesh.get("triangles") or ()
    triangle_parts = mesh.get("triangle_parts") or ()
    normal = [0.0, 0.0, 0.0]
    for index, part in enumerate(triangle_parts):
        if part != face:
            continue
        base = 3 * index
        try:
            a = positions[triangles[base]]
            b = positions[triangles[base + 1]]
            c = positions[triangles[base + 2]]
        except (IndexError, TypeError):
            continue
        ab = (b[0] - a[0], b[1] - a[1], b[2] - a[2])
        ac = (c[0] - a[0], c[1] - a[1], c[2] - a[2])
        normal[0] += ab[1] * ac[2] - ab[2] * ac[1]
        normal[1] += ab[2] * ac[0] - ab[0] * ac[2]
        normal[2] += ab[0] * ac[1] - ab[1] * ac[0]
    length = math.sqrt(sum(component * component for component in normal))
    if length < 1e-12:
        return None
    return tuple(component / length for component in normal)


def _push_pull(obj, element, distance):
    """Extrude or pocket the named face by ``distance`` in one transaction.

    ``distance`` is signed along the face's outward normal, which is read from the placed
    mesh — so the extrusion is built in **document coordinates**, exactly like the body it
    is fused to. A positive distance is fused, a negative one cut; both are one undoable
    transaction. The intermediate extrusion is hidden, so the boolean result is the only
    solid the display hook draws.

    Picking the cap a previous pull produced **edits that pull** instead of stacking a
    second feature over the same body; :func:`_extrusion_target` is how the geometry
    says which feature the face belongs to.
    """
    if abs(distance) < 1e-9:
        return {"ok": True}
    if not element:
        return {"ok": False, "error": "push/pull needs a face element"}

    existing = _extrusion_target(obj, element)
    if existing is not None:
        return _edit_extrusion(obj, existing, distance)

    normal = _face_normal(obj, element)
    if normal is None:
        return {"ok": False, "error": f"{element} is not a planar face"}

    doc = obj.Document
    label = "Extrude" if distance > 0.0 else "Pocket"
    doc.openTransaction(f"{label} {obj.Name}")
    try:
        extrusion = doc.getObject(f"{obj.Name}_Extrusion")
        if extrusion is None:
            extrusion = doc.addObject("Part::Extrusion", f"{obj.Name}_Extrusion")
        extrusion.Base = (obj, [element])
        extrusion.DirMode = "Custom"
        extrusion.Dir = FreeCAD.Vector(*normal)
        extrusion.Solid = True
        extrusion.LengthFwd = abs(distance)
        extrusion.Reversed = distance < 0.0
        extrusion.Visibility = False

        kind = "Part::Fuse" if distance > 0.0 else "Part::Cut"
        feature_name = f"{obj.Name}_{'Fuse' if distance > 0.0 else 'Cut'}"
        feature = doc.getObject(feature_name)
        if feature is None:
            feature = doc.addObject(kind, feature_name)
        feature.Base = obj
        feature.Tool = extrusion
        # No placement is copied from the body: the operands' shapes are already placed
        # (document coordinates), and the boolean's own `Placement` is the move a later
        # drag applies.
        doc.recompute()
        if _invalid(feature):
            doc.abortTransaction()
            return {
                "ok": False,
                "error": f"{label.lower()} on {element} failed; the body is unchanged",
            }
        doc.commitTransaction()
    except Exception as exc:
        doc.abortTransaction()
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": feature_name}


def _invalid(object_):
    """Whether a feature's last rebuild failed.

    A Part feature whose kernel operation refuses the input is marked invalid and keeps
    its previous `Shape` (or none on a first build). Committing that state is how a solid
    disappears from the viewport, so every edit checks it and aborts instead.
    """
    try:
        return "Invalid" in object_.State
    except Exception:  # noqa: BLE001 - an object without State is assumed valid
        return False


def _failure_of(object_):
    """The typed rebuild failure as the shell's `FailureView` dict, or ``None``.

    Read it **before** the transaction is aborted: the value lives on the feature, and
    the rollback removes it. A binding without the ``Failure`` property answers ``None``
    and the shell keeps the plain sentence.
    """
    try:
        raw = getattr(object_, "Failure", None)
        return json.loads(raw) if raw else None
    except Exception:  # noqa: BLE001 - an older binding keeps the sentence
        return None


def _edit_extrusion(obj, target, distance):
    """Change the extrusion a cap face belongs to, as one transaction.

    ``obj`` is the boolean the cap is drawn on and ``target`` is what
    :func:`_extrusion_target` resolved. The boolean is reused while the sign — and so
    the operation — stays the same; crossing zero swaps a fuse for a cut. The extrusion
    object is reused either way, so a body still has one push/pull feature.
    """
    extrusion, base_obj, base_element, current = target
    if abs(distance - current) < 1e-9:
        return {"ok": True, "feature": obj.Name}

    doc = obj.Document
    label = "Extrude" if distance > 0.0 else "Pocket"
    kind = "Part::Fuse" if distance > 0.0 else "Part::Cut"
    feature_name = f"{base_obj.Name}_{'Fuse' if distance > 0.0 else 'Cut'}"
    doc.openTransaction(f"{label} {base_obj.Name}")
    try:
        extrusion.Base = (base_obj, [base_element])
        extrusion.Solid = True
        extrusion.LengthFwd = abs(distance)
        extrusion.Reversed = distance < 0.0
        extrusion.Visibility = False

        feature = doc.getObject(feature_name)
        if feature is None:
            feature = doc.addObject(kind, feature_name)
        feature.Base = base_obj
        feature.Tool = extrusion
        # A move the user applied to the old result survives the edit. The operands are
        # already placed, so the *body's* placement must not be copied here: that would
        # move the result a second time.
        if obj.Name != feature_name and hasattr(obj, "Placement"):
            feature.Placement = obj.Placement
        # The cap's old boolean is retired when the operation changed; the extrusion it
        # pointed at is the one that just moved.
        if obj.Name != feature_name:
            doc.removeObject(obj.Name)
        doc.recompute()
        if _invalid(feature):
            doc.abortTransaction()
            return {
                "ok": False,
                "error": f"{label.lower()} edit failed; the body is unchanged",
            }
        doc.commitTransaction()
    except Exception as exc:
        doc.abortTransaction()
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": feature_name}


def _rollback(doc):
    """Undo the open transaction, then rebuild from the restored inputs.

    A rebuild the kernel refused marks the feature ``Invalid`` even though
    ``abortTransaction`` restores the values it was fed. Without a recompute that flag
    outlives the attempt and the inspector reports a healthy body as failed; the
    recompute rebuilds the previous shape from the rolled-back inputs and clears it.
    """
    doc.abortTransaction()
    try:
        doc.recompute()
    except Exception:  # noqa: BLE001 - a rollback that cannot rebuild is still rolled back
        pass


def _edit_dress_up(obj, mode, first, second):
    """Change an existing ``Part::Fillet``/``Chamfer`` in place, as one transaction.

    The picked face *is* the feature's own result, so the feature is the edit target:
    the base link and the edge selection stay as they are and only the value moves.
    """
    doc = obj.Document
    doc.openTransaction(f"{mode} {obj.Name}")
    try:
        if mode == "Fillet":
            obj.Radius = first
        else:
            obj.Distance = first
            obj.Distance2 = second
        doc.recompute()
        if _invalid(obj):
            failure = _failure_of(obj)
            _rollback(doc)
            return {
                "ok": False,
                "error": f"{mode.lower()} edit failed; the body is unchanged",
                "failure": failure,
            }
        doc.commitTransaction()
    except Exception as exc:
        _rollback(doc)
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": obj.Name}


def _interaction(obj, manipulator, action, element, values, host=None):
    """Apply a manipulator commit: a primitive create, a Part dress-up, a push/pull or a
    move.

    These operations reach this workbench:

    * ``box`` / ``cylinder`` / ``sphere`` / ``cone`` with ``create`` — a primitive
      tool's commit: the parameters, then the base point (a sphere's centre) and, for the
      two solids with an axis, the placement frame's normal. Nothing is named, so the
      object is new in every case. A ``box`` anchored on a face also carries ``host``
      (the body and face) and may commit ``cut`` instead of ``create``.
    * ``dress_up`` / ``fillet``/``chamfer`` — the Rust edge scrubber; ``values`` are
      the radius and the second distance.
    * ``push_pull`` / ``extrude``/``pocket`` — the Rust face stem; ``values[0]`` is the
      signed distance along the face normal. Outward is an ``extrude`` (fuse), inward a
      ``pocket`` (cut).
    * ``transform`` / ``apply`` — the generic ``TransformGizmo``; ``values`` are the 16
      row-major elements of the world-space transform, composed with the object's
      current placement (the same contract the toy workbench implements).

    The manipulator names its operation and orders the numbers; this hook owns what
    that means for Part. The feature is named ``<object>_<mode>`` and reused on later
    scrubs. The edit is one named transaction (a single undo step), and the document
    is recomputed before returning, so the caller can re-read :func:`stage_meshes`
    straight away.
    """
    if manipulator == "polyline" and action == "create":
        # A creating commit: there is no target object, the points are the input.
        return _create_polyline([float(value) for value in values])

    if manipulator == "box" and action in ("create", "cut"):
        # The Box tool's row committed: size, corner, and the anchor frame. A face-hosted
        # box also names the host body and may cut into it instead of adding a body.
        return _create_box(
            [float(value) for value in values],
            host=host,
            cut=action == "cut",
        )

    if manipulator in _SOLID_COMMITS and action == "create":
        # Cylinder / Sphere / Cone: the tool's numbers, then its base (or centre) and — for
        # the two solids with an axis — the placement frame's normal.
        return _SOLID_COMMITS[manipulator]([float(value) for value in values])

    if manipulator == "sketch_polyline" and action == "create":
        return _create_sketch_polyline([float(value) for value in values])

    if manipulator == SKETCH_DRAG_ID and action == SKETCH_DRAG_ACTION:
        # A plane grip on a sketch vertex: the two values are the drag's in-plane travel
        # in the sketch's own frame, and the solver decides where the point really lands.
        return _drag_sketch_point(obj, element, [float(value) for value in values])

    if manipulator == "transform" and action == "apply" and len(values) == 16:
        delta = FreeCAD.Placement(FreeCAD.Matrix(*values))
        doc = obj.Document
        doc.openTransaction(f"Move {obj.Name}")
        try:
            obj.Placement = delta * obj.Placement
            doc.recompute()
            doc.commitTransaction()
        except Exception as exc:
            doc.abortTransaction()
            return {"ok": False, "error": str(exc)}
        return {"ok": True}

    if manipulator == "push_pull" and action in ("extrude", "pocket") and values:
        return _push_pull(obj, element, float(values[0]))

    if manipulator != "dress_up":
        return None
    mode = {"fillet": "Fillet", "chamfer": "Chamfer"}.get(action)
    if mode is None:
        return None
    edges = [element] if element else []
    first = float(values[0]) if values else 0.0
    second = float(values[1]) if len(values) > 1 else 0.0

    # A dress-up whose own face or edge was picked is that feature: editing it is the
    # change the user asked for, not a second feature over its result (which the kernel
    # often refuses, emptying the viewport). Any *other* element of the result is a new
    # dress-up, as it should be.
    if element and str(getattr(obj, "TypeId", "")) == f"Part::{mode}":
        target = _dress_up_target(obj, element)
        if target is not None and target[0] == mode:
            # A declared handle carries one number; a chamfer's two distances are the
            # same when the feature is symmetric (the only chamfer it re-opens).
            return _edit_dress_up(obj, mode, first, second or first)

    return _apply_dress_up(obj, mode, edges, first, second)


def _apply_dress_up(obj, mode, edges, first, second):
    """Add a fillet or chamfer feature over ``edges`` as one transaction.

    Shared by the scrubber's commit and by the ``Part_Chamfer`` command, so a chamfer
    applied from a command and one applied from a handle are the same feature, and a
    later scrub or declared grip re-opens either.
    """
    doc = obj.Document
    feature_name = f"{obj.Name}_{mode}"
    doc.openTransaction(f"{mode} {obj.Name}")
    try:
        feature = doc.getObject(feature_name)
        if feature is None:
            feature = doc.addObject(f"Part::{mode}", feature_name)
        feature.Base = (obj, list(edges))
        if mode == "Fillet":
            feature.Radius = first
        else:
            feature.Distance = first
            feature.Distance2 = second or first
        doc.recompute()
        if _invalid(feature):
            failure = _failure_of(feature)
            _rollback(doc)
            return {
                "ok": False,
                "error": f"{mode.lower()} on {edges[0] if edges else 'the selection'} failed; the body is unchanged",
                "failure": failure,
            }
        doc.commitTransaction()
    except Exception as exc:
        _rollback(doc)
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": feature_name}


FerroCAD.register_display_provider(_display_mesh, default=True)
FerroCAD.register_interaction_provider(_interaction)


#: The smallest radius the scrubber holds; the probe's floor.
_PROBE_FLOOR = 1e-3
#: Halvings once the bracket is found: about a percent of it, finer than a drag can aim.
_PROBE_TRIALS = 6


def _link_sub(obj, name="Base"):
    """``(object, [element names])`` for a ``LinkSub`` property, or ``None``."""
    try:
        value = getattr(obj, name, None)
        if not value:
            return None
        target, elements = value[0], value[1]
    except (TypeError, IndexError, ValueError):
        return None
    if target is None:
        return None
    return target, [str(element) for element in (elements or ())]


def _extrusion_target(obj, element):
    """The existing extrusion that produced ``element``, with its base face.

    A push/pull is a hidden ``Part::Extrusion`` feeding a ``Part::Fuse``/``Part::Cut``.
    The picked cap is the base face translated by the signed length along its normal, so
    the two frames identify it without trusting the lineage (a document saved before the
    kernel recorded it does not carry one). The distance is signed by the extrusion's own
    ``Reversed``.

    Returns ``(extrusion, base object, base element, signed distance)`` or ``None``.
    """
    if str(getattr(obj, "TypeId", "")) not in ("Part::Fuse", "Part::Cut"):
        return None
    tool = getattr(obj, "Tool", None)
    if tool is None or str(getattr(tool, "TypeId", "")) != "Part::Extrusion":
        return None
    linked = _link_sub(tool)
    if linked is None or not linked[1]:
        return None
    base_obj, elements = linked
    distance = float(getattr(tool, "LengthFwd", 0.0) or 0.0)
    if bool(getattr(tool, "Reversed", False)):
        distance = -distance
    if not _is_extrusion_cap(obj, element, base_obj, elements[0], distance):
        return None
    return tool, base_obj, elements[0], distance


def _is_extrusion_cap(obj, element, base_obj, base_element, distance):
    """Whether ``element`` is the face the extrusion's sweep produced.

    The cap is the base face translated by the signed length along its normal. Checking
    that (instead of a name) also covers a document whose stored element map predates the
    provenance the kernel now records.
    """
    if not element.startswith("Face"):
        return False
    base = _face_frame(base_obj, base_element)
    cap = _face_frame(obj, element)
    if base is None or cap is None:
        return False
    normal = base["z"]
    if sum(normal[axis] * cap["z"][axis] for axis in range(3)) < 0.999:
        return False
    spread = max(
        abs(cap["origin"][axis] - (base["origin"][axis] + normal[axis] * distance))
        for axis in range(3)
    )
    try:
        diagonal = float(obj.Shape.BoundBox.DiagonalLength)
    except Exception:  # noqa: BLE001 - a shape without a bound box still has a scale
        diagonal = 1.0
    return spread <= 1e-6 * max(diagonal, 1.0)


def _axis_parallels_an_edge(axis, base_obj, edges):
    """Whether `axis` runs along one of the feature's filleted edges."""
    for edge_name in edges:
        try:
            direction = base_obj.Shape.getElement(edge_name).Curve.Direction
        except Exception:  # noqa: BLE001 - a curved edge has no single direction
            continue
        dot = abs(axis.x * direction.x + axis.y * direction.y + axis.z * direction.z)
        if dot >= 0.999:
            return True
    return False


def _fillet_rounds(obj, base_obj, edges, radius):
    """The faces this fillet created.

    A round is the cylinder of the feature's own radius whose axis runs parallel to a
    filleted edge. Geometry identifies it, so this answers on a document saved before the
    kernel recorded provenance; the surface type keeps a coincidental cylinder out.

    ``radius`` is coerced: a caller may hand over the feature's own ``Radius`` property,
    which is a ``Quantity`` (``2 mm``) rather than a float, and mixing the two makes the
    tolerance comparison raise — silently skipping every face.
    """
    try:
        radius = float(radius)
    except Exception:  # noqa: BLE001 - a value with no magnitude cannot match a surface
        return []
    shape = getattr(obj, "Shape", None)
    if shape is None:
        return []
    try:
        parts = [
            name
            for name in list(shape.mesh().get("parts") or ())
            if name.startswith("Face")
        ]
    except Exception:  # noqa: BLE001 - a shape without a mesh has no rounds
        return []
    rounds = []
    for name in parts:
        try:
            surface = shape.getElement(name).Surface
        except Exception:  # noqa: BLE001 - an element the shape cannot resolve
            continue
        if type(surface).__name__ != "Cylinder":
            continue
        try:
            if abs(float(surface.Radius) - radius) > 1e-6 * max(1.0, radius):
                continue
            axis = surface.Axis
        except Exception:  # noqa: BLE001 - a surface without an axis is not a round
            continue
        if _axis_parallels_an_edge(axis, base_obj, edges):
            rounds.append(name)
    return rounds


def _plane_of(face):
    """``(normal, point)`` for a planar face, or ``None`` for any other surface."""
    try:
        surface = face.Surface
        if type(surface).__name__ != "Plane":
            return None
        return (surface.Axis, surface.Position)
    except Exception:  # noqa: BLE001 - a surface without a plane is not a band
        return None


def _same_plane(a, b):
    """Whether two ``(normal, point)`` planes are the same infinite plane."""
    normal_a, point_a = a
    normal_b, point_b = b
    try:
        if normal_a.cross(normal_b).Length > 1e-6:
            return False
        return abs((point_a - point_b).dot(normal_b)) <= 1e-6
    except Exception:  # noqa: BLE001 - a vector without these operations is not a plane
        return False


def _chamfer_bands(obj, base_obj):
    """The faces a chamfer added over its base: the result's planes the base lacks.

    A chamfer **rebuilds** its solid, so its edges are new ``TopoDS`` shapes and topology
    identity (``isSame``) never matches them to the base's edges — every edge would look
    added and every pick would re-open the feature. The band, however, is the one face
    that sits on a plane the base body does not have, so it is recognised by geometry
    instead: a plane is new when its normal is the base plane's normal (or its negative)
    and one of its points lies on it.
    """
    try:
        base_planes = [
            plane
            for plane in (_plane_of(face) for face in base_obj.Shape.Faces)
            if plane is not None
        ]
    except Exception:  # noqa: BLE001 - a base without a shape is not a chamfer
        return []
    if not base_planes:
        return []
    try:
        parts = list(obj.Shape.mesh().get("parts") or ())
    except Exception:  # noqa: BLE001 - a shape without a mesh has no bands
        return []
    bands = []
    for name in parts:
        if not name.startswith("Face"):
            continue
        try:
            plane = _plane_of(obj.Shape.getElement(name))
        except Exception:  # noqa: BLE001 - an element the shape cannot resolve
            continue
        if plane is not None and not any(_same_plane(plane, other) for other in base_planes):
            bands.append(name)
    return bands


def _dress_up_target(obj, element):
    """``(mode, first, second)`` when ``element`` belongs to an existing dress-up.

    Two selections re-open a feature: the **face it created**, and any **edge of that
    face**. The second matters because the compiled edge scrubber arms there, and a new
    fillet on one of the round's own seams is exactly the edit the kernel refuses —
    leaving an invalid feature and an empty viewport. The boundaries are read from the
    face itself (`Face.Edges`), so the test is exact rather than positional.

    A fillet answers `("Fillet", radius, 0)`. A chamfer answers
    `("Chamfer", d1, d2)`: the declared handle now carries **both** distances (its
    second is `value_v` labelled `D2`), so an asymmetric chamfer re-opens instead of
    being declined. A fillet's round is a cylinder at `Radius`; a chamfer's is a band of
    planes, so it is recognised by the **new plane** the feature added over its base (see
    :func:`_chamfer_bands`), which survives the rebuild that makes identity checks fail.
    """
    type_id = str(getattr(obj, "TypeId", ""))
    if type_id not in ("Part::Fillet", "Part::Chamfer"):
        return None
    linked = _link_sub(obj)
    if linked is None or not linked[1] or not element:
        return None
    base_obj, edges = linked

    if type_id == "Part::Fillet":
        radius = float(getattr(obj, "Radius", 0.0) or 0.0)
        if radius <= 0.0:
            return None
        rounds = _fillet_rounds(obj, base_obj, edges, radius)
        if not rounds:
            return None
        if element in rounds:
            return ("Fillet", radius, 0.0)
        if not element.startswith("Edge"):
            return None
        try:
            picked = obj.Shape.getElement(element)
        except Exception:  # noqa: BLE001 - an element the shape cannot resolve
            return None
        for name in rounds:
            try:
                boundary = obj.Shape.getElement(name).Edges
            except Exception:  # noqa: BLE001 - a face without edges is not a round
                continue
            if any(picked.isSame(edge) for edge in boundary):
                return ("Fillet", radius, 0.0)
        return None

    # A chamfer: the picked element must be the band the feature added over its base, or
    # one of the band's own boundary edges (where the compiled scrubber arms).
    distance = float(getattr(obj, "Distance", 0.0) or 0.0)
    second = float(getattr(obj, "Distance2", distance) or distance)
    if distance <= 0.0:
        return None
    bands = _chamfer_bands(obj, base_obj)
    if not bands:
        return None
    if element.startswith("Face"):
        return ("Chamfer", distance, second) if element in bands else None
    if not element.startswith("Edge"):
        return None
    try:
        picked = obj.Shape.getElement(element)
    except Exception:  # noqa: BLE001 - an element the shape cannot resolve
        return None
    # The picked edge and the band's edges both belong to `obj.Shape`, so identity holds
    # here even though the body was rebuilt.
    for name in bands:
        try:
            boundary = obj.Shape.getElement(name).Edges
        except Exception:  # noqa: BLE001 - a face without edges is not the band
            continue
        if any(picked.isSame(edge) for edge in boundary):
            return ("Chamfer", distance, second)
    return None


def _face_frame(obj, element):
    """The world frame of a face: origin at its area-weighted centroid, z its normal.

    The mesh the display hook draws is already in world coordinates, so the frame a
    declared handle needs is read straight off it, exactly as :func:`_face_normal` does.
    """
    shape = getattr(obj, "Shape", None)
    if shape is None or shape.isNull():
        return None
    mesh = shape.mesh()
    parts = list(mesh.get("parts") or ())
    try:
        face = parts.index(element)
    except ValueError:
        return None
    positions = mesh.get("positions") or ()
    triangles = mesh.get("triangles") or ()
    triangle_parts = mesh.get("triangle_parts") or ()
    normal = [0.0, 0.0, 0.0]
    centroid = [0.0, 0.0, 0.0]
    weight = 0.0
    for index, part in enumerate(triangle_parts):
        if part != face:
            continue
        base = 3 * index
        try:
            a = positions[triangles[base]]
            b = positions[triangles[base + 1]]
            c = positions[triangles[base + 2]]
        except (IndexError, TypeError):
            continue
        ab = (b[0] - a[0], b[1] - a[1], b[2] - a[2])
        ac = (c[0] - a[0], c[1] - a[1], c[2] - a[2])
        cross = (
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        )
        area = 0.5 * math.sqrt(sum(component * component for component in cross))
        weight += area
        for axis in range(3):
            normal[axis] += cross[axis]
            centroid[axis] += area * (a[axis] + b[axis] + c[axis]) / 3.0
    if weight <= 0.0:
        return None
    length = math.sqrt(sum(component * component for component in normal))
    if length <= 1e-12:
        return None
    z = tuple(component / length for component in normal)
    centroid = tuple(component / weight for component in centroid)
    # Any unit vector perpendicular to the normal, then a right-handed y = z x x.
    helper = (1.0, 0.0, 0.0) if abs(z[0]) < 0.9 else (0.0, 1.0, 0.0)
    x = (
        helper[1] * z[2] - helper[2] * z[1],
        helper[2] * z[0] - helper[0] * z[2],
        helper[0] * z[1] - helper[1] * z[0],
    )
    x_length = math.sqrt(sum(component * component for component in x))
    x = tuple(component / x_length for component in x)
    y = (
        z[1] * x[2] - z[2] * x[1],
        z[2] * x[0] - z[0] * x[2],
        z[0] * x[1] - z[1] * x[0],
    )
    return {
        "origin": list(centroid),
        "x": list(x),
        "y": list(y),
        "z": list(z),
    }


#: The declared grips' mesh, in the handle frame's own units (the host scales it to its
#: pixel `size`). A double cone, so it reads as a handle from any camera.
_GRIP_SHAPE = {
    "positions": [
        [0.0, 0.0, -1.0],
        [0.0, 0.0, 1.0],
        [0.16, 0.0, 0.0],
        [0.0, 0.16, 0.0],
        [-0.16, 0.0, 0.0],
        [0.0, -0.16, 0.0],
    ],
    "normals": [
        [0.0, 0.0, -1.0],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, -1.0, 0.0],
    ],
    "triangles": [
        1, 2, 3, 1, 3, 4, 1, 4, 5, 1, 5, 2,
        0, 3, 2, 0, 4, 3, 0, 5, 4, 0, 2, 5,
    ],
    "edges": [],
}


#: The manipulator id the sketch vertex grips commit under, and its one operation.
#:
#: A grip is a *plane* handle: it drags in the sketch's own plane and commits the two
#: frame-local coordinates, so the edit is the solver's — the manipulator never touches
#: the document.
SKETCH_DRAG_ID = "sketch_drag"
SKETCH_DRAG_ACTION = "drag"

#: How close a vertex must be to a geometry endpoint to be *that* endpoint, in mm. The
#: answer comes from the same OCCT shape, so a shared vertex is exact; the tolerance only
#: absorbs the projection through the placement.
SKETCH_POINT_TOLERANCE = 1e-6


def _sketch_axes(sketch):
    """The sketch plane's world axes: local `(x, y, z)` mapped by its `Placement`.

    A sketch's geometry lives in its own local XY plane; the placement puts that plane
    into the model. The vertex grips live in the same frame, so a drag's two coordinates
    are the sketch's own — which is exactly what `drag(geometry, pos, target)` takes.
    """
    rotation = sketch.Placement.Rotation
    return [
        tuple(rotation.multVec(FreeCAD.Vector(axis)))
        for axis in ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
    ]


def _sketch_vertex_specs(obj, element):
    """One plane grip per topological vertex of a sketch, as declarative handles.

    The vertices are the **shape's**, so a corner shared by two segments is one grip (the
    display dedups it the same way) and `VertexN` is the name a selection reports. The
    grip sits on the vertex in the sketch's own plane; the drag is a pair of local
    coordinates, and the constraint solve is what decides how far the point really goes.

    A vertex that is fully constrained still gets a grip: the drag reports the degrees of
    freedom it kept and moves nothing, which is the honest refusal rather than a grip
    that silently disappears.
    """
    if str(getattr(obj, "TypeId", "")) != "Sketcher::SketchObject":
        return None
    shape = getattr(obj, "Shape", None)
    vertexes = list(getattr(shape, "Vertexes", []) or []) if shape is not None else []
    if not vertexes:
        return None
    axes = _sketch_axes(obj)
    specs = []
    for index, vertex in enumerate(vertexes):
        name = "Vertex%d" % (index + 1)
        if element and element != name:
            continue
        point = vertex.Point
        specs.append(
            {
                "id": SKETCH_DRAG_ID,
                "action": SKETCH_DRAG_ACTION,
                "element": name,
                "frame": {
                    "origin": [point.x, point.y, point.z],
                    "x": list(axes[0]),
                    "y": list(axes[1]),
                    "z": list(axes[2]),
                },
                "axis": "z",
                "kind": "plane",
                "value": 0.0,
                "value_v": 0.0,
                "size": 26.0,
                "decimals": 2,
                "label": "P",
                "shape": _GRIP_SHAPE,
                "readout": "{value}, {value_v} mm",
            }
        )
    return specs or None


def _sketch_vertex_target(obj, element):
    """`(geometry index, PointPos, local point)` of the sketch vertex `element` names.

    The vertex name resolves to a world point, which is un-placed into the sketch's local
    frame; the nearest geometry endpoint (or a circle's centre) is the point
    `drag(geometry, pos, target)` moves. A coincident corner has several matches —
    segment *i*'s end and segment *i+1*'s start — and the lowest index wins: the
    `Coincident` constraint is what drags the other half, so the choice does not change
    the result.
    """
    if not element:
        return None
    shape = getattr(obj, "Shape", None)
    if shape is None:
        return None
    try:
        world = shape.getElement(element).Point
    except Exception:
        return None
    local = obj.Placement.inverse().multVec(world)
    best = None
    for index, geometry in enumerate(getattr(obj, "Geometry", []) or []):
        edges = list(getattr(geometry, "Edges", []) or [])
        if not edges:
            continue
        edge = edges[0]
        vertexes = list(getattr(edge, "Vertexes", []) or [])
        if len(vertexes) >= 2:
            candidates = [(1, vertexes[0].Point), (2, vertexes[-1].Point)]
        elif len(vertexes) == 1 and hasattr(edge.Curve, "Center"):
            # A full circle has one seam vertex and no endpoints; its centre is the
            # point a constraint acts on.
            candidates = [(3, edge.Curve.Center)]
        else:
            continue
        for pos, candidate in candidates:
            distance = candidate.sub(local).Length
            if distance > SKETCH_POINT_TOLERANCE:
                continue
            if best is None or (index, pos) < (best[0], best[1]):
                best = (index, pos, candidate)
    return best


def _drag_sketch_point(obj, element, values):
    """Move one sketch vertex by the grip's in-plane travel, through the solver.

    The grip reports where the pointer went in the sketch's own plane; the edit is
    ``SketchObject.drag``, so every hard constraint still holds (a horizontal edge stays
    horizontal, a datum keeps its value) and the linked `Part::Extrusion` follows on the
    recompute in the same transaction.
    """
    if len(values) < 2:
        return {"ok": False, "error": "a sketch drag needs two coordinates"}
    target = _sketch_vertex_target(obj, element)
    if target is None:
        return {
            "ok": False,
            "error": "%s is not a point of the sketch" % (element or "the selection"),
        }
    index, pos, start = target
    point = FreeCAD.Vector(start.x + float(values[0]), start.y + float(values[1]), 0.0)
    doc = obj.Document
    doc.openTransaction("Drag %s" % obj.Name)
    try:
        dof = obj.drag(index, pos, point)
        if dof < 0:
            doc.abortTransaction()
            return {"ok": False, "error": "the sketch did not solve; nothing moved"}
        doc.recompute()
        doc.commitTransaction()
    except Exception as exc:  # noqa: BLE001 - a failed drag must leave the sketch solved
        doc.abortTransaction()
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": obj.Name, "status": "%d DOF" % dof}


def _manipulator_specs(obj, element):
    """Declared handles that the compiled factories cannot arm.

    Two cases reach here, and neither can be a compiled Rust factory:

    * a **sketch vertex** — the request needs the sketch's own plane and its vertex list,
      which are document state. Each grip is a plane handle that commits the two local
      coordinates of the drag, so the solver performs the edit;
    * an applied dress-up's **face**, which is: the edge it came from no longer exists. A
      declared grip at the face's centroid, seeded with the value the feature holds,
      re-opens it — and its commit is the same ``dress_up``/``fillet`` or
      ``dress_up``/``chamfer`` the compiled scrubber sends, so the edit path is shared. A
      chamfer grip publishes **two** scalars (`D1`/`D2`) so an asymmetric chamfer's two
      distances both survive the edit. A round *edge* needs no grip: the compiled
      scrubber arms there and its commit edits the feature (see
      :func:`_dress_up_target`).
    """
    sketch = _sketch_vertex_specs(obj, element)
    if sketch:
        return sketch
    if not element or not element.startswith("Face"):
        return None
    target = _dress_up_target(obj, element)
    if target is None:
        return None
    mode, value, second = target
    frame = _face_frame(obj, element)
    if frame is None:
        return None
    label = "R" if mode == "Fillet" else "D1"
    spec = {
        "id": "dress_up",
        "action": mode.lower(),
        # The grip rides the face the user picked, which is also the element the edit
        # resolves back to the feature through.
        "element": element,
        "frame": frame,
        "axis": "z",
        "kind": "axis",
        "value": value,
        "min": _PROBE_FLOOR,
        "decimals": 3,
        "label": label,
        "size": 42.0,
        "shape": _GRIP_SHAPE,
        "readout": "%s {value} mm" % label,
    }
    if mode == "Chamfer":
        # The second distance is a live scalar, not decoration: the declared handle
        # publishes it as `D2`, seeds it from the probe and commits both.
        spec["value_v"] = second
        spec["second_label"] = "D2"
        spec["readout"] = "D1 {value} × {value_v} mm"
    return [spec]


def _fillet_shape_and_edge(obj, element):
    """The shape and edge names a dress-up radius is measured against.

    A selection that belongs to an existing ``Part::Fillet`` — its round, or one of the
    round's edges — is the feature's own result, so the trial fillets run on its *base*
    shape and **every** edge the feature names. That list is what makes a multi-edge
    fillet report a joint ceiling: one bisection over the whole selection cannot
    over-state what the combined feature survives. Any other edge, **including another
    edge of a filleted body**, is an edge of the shape on screen: the trial fillets run
    on that shape with that single edge.

    A chamfer is not measured here at all: its distances are not a fillet radius, so it
    would need its own search. Returning ``None`` keeps the probe from publishing a
    fillet range for a re-opened chamfer.
    """
    if not element:
        return None
    type_id = str(getattr(obj, "TypeId", ""))
    if type_id == "Part::Chamfer":
        return None
    if type_id == "Part::Fillet" and (
        _dress_up_target(obj, element) is not None
    ):
        linked = _link_sub(obj)
        if linked is None or not linked[1]:
            return None
        base_obj, edges = linked
        shape = getattr(base_obj, "Shape", None)
        if shape is None:
            return None
        return shape, list(edges)
    if not element.startswith("Edge"):
        return None
    shape = getattr(obj, "Shape", None)
    if shape is None:
        return None
    return shape, [element]


def _largest_fillet(shape, edges, floor, guess, cap):
    """The largest radius ``shape.makeFillet`` completes on ``edges``, or ``None``.

    ``floor`` is assumed (and verified) to fit. The search grows from ``guess``,
    doubling until something fails, then bisects; past ``cap`` it gives up and reports
    that no ceiling was found rather than inventing one. Every step is a real kernel call
    on the current shape: the document is never touched.

    ``edges`` is the whole selection the feature names, so a joint fillet is measured as
    the kernel completes it rather than edge by edge.
    """

    def fits(radius):
        try:
            filleted = shape.makeFillet(radius, edges)
        except Exception:  # noqa: BLE001 - a trial that fails is the answer
            return False
        # OCC can return an invalid solid without raising; that is a failure too.
        try:
            return bool(filleted.isValid())
        except Exception:  # noqa: BLE001 - a shape without the check is trusted
            return True

    if not fits(floor):
        return None
    if fits(guess):
        low = guess
        high = guess * 2.0
        while high <= cap and fits(high):
            low, high = high, high * 2.0
        if high > cap:
            # Nothing inside the body's own range failed: there is no ceiling to claim.
            return None
    else:
        low, high = floor, guess
    for _ in range(_PROBE_TRIALS):
        mid = 0.5 * (low + high)
        if fits(mid):
            low = mid
        else:
            high = mid
    return low


def _fillet_bounds(obj, element):
    """The radius range this edge's fillet actually survives, by kernel bisection.

    The shell can prove only the floor from the tessellation — half a body's extent is
    *not* a ceiling, because a single edge of a cube takes a fillet larger than that.
    This asks the kernel instead: ``Shape.makeFillet`` for a series of radii on the
    current shape, so the ceiling is the value that stops working. When the feature
    selects several edges the whole selection is trialled at each radius, so the answer
    is the joint ceiling.

    It runs once per arming (the host caches the answer until the shape changes). The
    factory arms fillets only; a chamfer would need its own search and reports none.
    """
    target = _fillet_shape_and_edge(obj, element)
    if target is None:
        return None
    shape, edge_names = target
    try:
        edges = [shape.getElement(name) for name in edge_names]
        box = shape.BoundBox
    except Exception:
        return None
    lengths = (box.XLength, box.YLength, box.ZLength)
    if min(lengths) <= 0.0:
        return None
    # A working guess and a cap of twice the body's largest extent: past that the feature
    # is meaningless, so "no failure found" is the honest answer.
    guess = max(min(lengths) / 8.0, _PROBE_FLOOR * 2.0)
    cap = 2.0 * max(lengths)
    top = _largest_fillet(shape, edges, _PROBE_FLOOR, guess, cap)
    if top is None:
        return None
    return {
        "min": _PROBE_FLOOR,
        "max": top,
        "note": "kernel bisection (%d halvings)" % _PROBE_TRIALS,
    }


def _manipulator_probe(obj, element, manipulator):
    """What this selection already carries, and the range the kernel completes.

    Push/pull seeds from the extrusion whose cap was picked; a dress-up seeds from the
    fillet or chamfer whose round/band (face or edge) was picked — a chamfer seeds both
    distances. The range is the fillet bisection — the only operation here with a ceiling
    the kernel can prove, and a joint one when the feature selects several edges. When a
    seed is present its note is the user-facing one, because the row prints it: it is how
    "this edits what you already have" is said without a modal.
    """
    if not element:
        # A whole-object selection has no sub-element to follow.
        return None
    if manipulator == "push_pull":
        target = _extrusion_target(obj, element)
        if target is None:
            return None
        return {"values": [target[3]], "note": "editing the existing extrusion"}
    if manipulator != "dress_up":
        return None
    answer = {}
    target = _dress_up_target(obj, element)
    if target is not None:
        # A chamfer re-opens both distances (the declared grip carries `D1`/`D2`); a
        # fillet has one radius.
        answer["values"] = [target[1], target[2]] if target[0] == "Chamfer" else [target[1]]
        # The kind, not just the number: Slot 3 opens `Fillet` or `Chamfer` from this,
        # so a picked chamfer band is edited as a chamfer instead of a fillet.
        answer["mode"] = target[0].lower()
        answer["note"] = "editing the existing %s" % target[0].lower()
    bounds = _fillet_bounds(obj, element)
    if bounds is not None:
        answer["min"] = bounds["min"]
        answer["max"] = bounds["max"]
        if target is None:
            answer["note"] = bounds["note"]
    return answer or None


FerroCAD.register_manipulator_probe(_manipulator_probe)
FerroCAD.register_manipulator_provider(_manipulator_specs)


#: The parametric edition's appearance preset (declared, not yet materialised).
#:
#: Parametric is the neutral edition: no workbench supplies its own surface colour,
#: so Part objects are the opaque steel grey in `DEFAULT_COLOR` (linear
#: ``Y = 0.376``), and the gizmo has no blue object to fight. The preset deliberately pins today's tokens rather than changing
#: them, so a reset restores the familiar look even if a shared default moves
#: later. Declaring the values also documents that the grey edition owns a
#: neutral palette, unlike the toy's contrast preset.
APPEARANCE_PRESETS = {
    "gizmo": {
        "active_color": "#38bdf8",
        "inactive_color": "#94a3b8",
    },
    "axis": {
        "color_x": "#f87171",
        "color_y": "#4ade80",
        "color_z": "#38bdf8",
    },
    "grid": {
        "color": "#94a3b8",
    },
}


def _register_appearance():
    """Declare the parametric preset through the GUI facade (idempotent)."""
    for feature, values in APPEARANCE_PRESETS.items():
        FerroCADGui.registerAppearancePreset(feature, values)


_register_appearance()


def _add_appearance(obj):
    """Add the display properties a bare ``Part::Feature`` does not define.

    Part objects have no view provider in this build, so the appearance is a pair of
    dynamic properties the display hook reads. The names and values match the toy
    workbench's ``DisplayMode``/``Color`` convention.
    """
    obj.addProperty(
        "App::PropertyEnumeration", "DisplayMode", "Part", "How the object is drawn"
    )
    obj.DisplayMode = list(_DISPLAY_MODES)
    obj.DisplayMode = "ShadedWithEdges"
    obj.addProperty("App::PropertyColor", "Color", "Part", "Surface colour")
    obj.Color = [DEFAULT_COLOR]
    return obj


def _add_box(doc, length, width, height, x, y, name, z=0.0):
    """Add the object and its properties; the caller owns the transaction."""
    box = doc.addObject("Part::Feature", name)
    box.Shape = Part.makeBox(float(length), float(width), float(height))
    _add_appearance(box)
    box.Placement = FreeCAD.Placement(
        FreeCAD.Vector(float(x), float(y), float(z))
    )
    return box


def makeBox(
    length=DEFAULT_LENGTH,
    width=DEFAULT_WIDTH,
    height=DEFAULT_HEIGHT,
    x=0.0,
    y=0.0,
    name="Box",
    z=0.0,
):
    """Create a Part box in the active document as one undoable transaction.

    This is the workbench's creation command: it adds a typed object with its
    properties, and the shell picks it up through the display hook on the next sync.
    """
    doc = FreeCAD.ActiveDocument
    if doc is None:
        doc = FreeCAD.newDocument("Unnamed")
    doc.openTransaction("Create Box")
    try:
        box = _add_box(doc, length, width, height, x, y, name, z)
        doc.recompute()
        doc.commitTransaction()
    except Exception:
        doc.abortTransaction()
        raise
    return box


def _datum_axis(frame, key):
    """One finite ``[x, y, z]`` axis from a datum-plane payload."""
    value = frame.get(key) if isinstance(frame, dict) else None
    if not isinstance(value, (list, tuple)) or len(value) != 3:
        raise ValueError(f"datum plane {key} must be three numbers")
    try:
        components = tuple(float(component) for component in value)
    except (TypeError, ValueError):
        raise ValueError(f"datum plane {key} must be three numbers") from None
    if not all(math.isfinite(component) for component in components):
        raise ValueError(f"datum plane {key} must be finite")
    return components


def _datum_unit(vector):
    """`vector` scaled to unit length (the caller has already rejected zero)."""
    length = math.sqrt(sum(component * component for component in vector))
    return tuple(component / length for component in vector)


def add_datum_plane(payload: str) -> str:
    """Create a selectable datum plane from the active workplane frame.

    The workplane is transient viewport state, so the shell owns the live frame and
    passes it here when ``App_SaveDatumPlane`` runs: ``origin`` is the plane marker
    in world millimetres, ``u``/``v`` are its in-plane axes and ``u × v`` its
    normal. The frame becomes the object's ``Placement`` (origin + a rotation whose
    local X/Y/Z are ``u``/``v``/``n``); ``Part::DatumPlane.execute`` derives the
    square ``Face1`` from that placement and ``Size`` on recompute.

    The object is added in one undoable transaction. The reply is
    ``{"ok": true, "object": <name>}``, or ``{"ok": false, "error": "..."}`` for a
    malformed or degenerate frame (a zero-length or parallel ``u``/``v``) or a
    kernel failure.
    """
    try:
        frame = json.loads(payload)
        origin = _datum_axis(frame, "origin")
        u = _datum_axis(frame, "u")
        v = _datum_axis(frame, "v")
    except (TypeError, ValueError) as exc:
        return json.dumps({"ok": False, "error": str(exc)})

    length_u = math.sqrt(sum(component * component for component in u))
    length_v = math.sqrt(sum(component * component for component in v))
    if length_u <= 1e-12 or length_v <= 1e-12:
        return json.dumps(
            {"ok": False, "error": "datum plane u and v must be non-zero"}
        )
    normal = (
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    )
    cross = math.sqrt(sum(component * component for component in normal))
    if cross <= 1e-9 * length_u * length_v:
        return json.dumps(
            {"ok": False, "error": "datum plane u and v must not be parallel"}
        )

    # The object's `Placement` is the single source of truth: its rotation maps the
    # local X/Y plane onto this frame. Normalize the basis (the viewport already
    # does, but a script/mod payload need not) and take local Y = n x u, which is
    # right-handed even if the payload's `v` was slightly off-plane.
    u = _datum_unit(u)
    normal = _datum_unit(normal)
    v_unit = (
        normal[1] * u[2] - normal[2] * u[1],
        normal[2] * u[0] - normal[0] * u[2],
        normal[0] * u[1] - normal[1] * u[0],
    )
    try:
        rotation = FreeCAD.Rotation(
            FreeCAD.Vector(*u),
            FreeCAD.Vector(*v_unit),
            FreeCAD.Vector(*normal),
        )
    except Exception as exc:
        return json.dumps({"ok": False, "error": str(exc)})

    doc = FreeCAD.ActiveDocument
    if doc is None:
        doc = FreeCAD.newDocument("Unnamed")
    doc.openTransaction("Datum plane")
    try:
        obj = doc.addObject("Part::DatumPlane", "DatumPlane")
        obj.Label = "DatumPlane"
        obj.Placement = FreeCAD.Placement(FreeCAD.Vector(*origin), rotation)
        # `Size` is an `App::PropertyLength`: the side of the square. The object's
        # `execute` derives the `Face1` shape from `Placement` + `Size` on recompute.
        obj.Size = "100 mm"
        doc.recompute()
        doc.commitTransaction()
    except Exception as exc:
        doc.abortTransaction()
        return json.dumps({"ok": False, "error": str(exc)})
    return json.dumps({"ok": True, "object": obj.Name})


def _box_basis(values):
    """The placement frame `(u, v, n)` a box commit carries, or the world axes.

    The tool sends `[w, l, h, x, y, z, u, v, n]`; an older/short commit (a script or a
    test) falls back to the world axes, which is exactly `Part.makeBox`'s own frame.
    """
    if len(values) >= 15:
        return (
            tuple(values[6:9]),
            tuple(values[9:12]),
            tuple(values[12:15]),
        )
    return (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)


def _local_box(w, l, h, x, y, z, basis):
    """A box built in a world-space frame `(origin, u, v, n)`.

    Every stored shape is in **document coordinates** (each object's `execute` applies its
    `Placement` before storing), so a boolean operand must be built in that same space.
    Converting through a host's inverse placement would double the host's move — the tool
    would land at the difference and a moved body would neither fuse nor cut.
    """
    u, v, n = (FreeCAD.Vector(*axis) for axis in basis)
    origin = FreeCAD.Vector(x, y, z)
    # Row-major with the translation in slots 3/7/11, the layout `transformGeometry`
    # documents. The columns are the frame's axes, so `(a, b, c)` maps to
    # `origin + a·u + b·v + c·n`.
    matrix = [
        u.x, v.x, n.x, origin.x,
        u.y, v.y, n.y, origin.y,
        u.z, v.z, n.z, origin.z,
        0.0, 0.0, 0.0, 1.0,
    ]
    return Part.makeBox(w, l, h).transformGeometry(FreeCAD.Matrix(*matrix))


def _hosted_box(host, w, l, h, x, y, z, basis, cut):
    """Fuse or cut a box into `host` in one transaction.

    The box is a hidden `Part::Feature` and the operation is a `Part::Fuse`/`Part::Cut`
    over `host`, the same feature shape `_push_pull` uses. Both operands are in document
    coordinates (the host's shape already carries its placement), so the boolean composes
    them there and the result needs no placement of its own. The engine stops drawing a
    body consumed as a boolean's `Base`, so the result replaces the host on stage.
    """
    doc = host.Document
    try:
        tool_shape = _local_box(w, l, h, x, y, z, basis)
    except Exception as exc:  # noqa: BLE001 - one bad commit must not break the shell
        return {"ok": False, "error": str(exc)}
    label = "Cut" if cut else "Add"
    doc.openTransaction(f"{label} {host.Name}")
    try:
        tool = doc.getObject(f"{host.Name}_Box")
        if tool is None:
            tool = doc.addObject("Part::Feature", f"{host.Name}_Box")
        tool.Shape = tool_shape
        tool.Placement = FreeCAD.Placement()
        # The box is the operation's history, not a body of its own.
        tool.Visibility = False

        kind = "Part::Cut" if cut else "Part::Fuse"
        feature_name = f"{host.Name}_{label}"
        feature = doc.getObject(feature_name)
        if feature is None:
            feature = doc.addObject(kind, feature_name)
        feature.Base = host
        feature.Tool = tool
        # No placement is copied from the host: the operands are already placed, and a
        # boolean's own `Placement` is the move a later drag applies.
        doc.recompute()
        if _invalid(feature):
            doc.abortTransaction()
            return {
                "ok": False,
                "error": f"{label.lower()} on {host.Name} failed; the body is unchanged",
            }
        doc.commitTransaction()
    except Exception as exc:  # noqa: BLE001 - one bad commit must not break the shell
        doc.abortTransaction()
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": feature_name}


def _create_box(values, host=None, cut=False):
    """One `box` commit: width, length, height, the corner and the anchor frame.

    The tool's `W` runs along the placement frame's `u` (world X for the workplane),
    `L` along `v` and `H` along the normal, which is `Part.makeBox`'s own (X, Y, Z)
    order — so the numbers go in unchanged and the box the strip showed is the box
    that lands.

    A **negative** height is a box that grows the other way along the normal: the
    face-hosted `⊖ Cut` sends `-H` so the pocket goes *into* the body instead of out of
    it. The box itself is always built from positive numbers, so the corner simply
    moves by `n·H` and the depth becomes `|H|`.

    With a ``host`` (a face the press anchored on), the box is fused into the body
    (`Add`) or cut out of it (`cut=True`) instead of becoming a separate body. Both are
    one transaction; the host is consumed by the boolean, so the result is the only body
    drawn.
    """
    if len(values) < 6:
        return {"ok": False, "error": "a box needs a size and a corner"}
    w, l, h, x, y, z = (float(value) for value in values[:6])
    if min(w, l) <= 0.0 or h == 0.0:
        return {"ok": False, "error": "a box needs a positive size"}
    host_object = (host or {}).get("object")
    basis = _box_basis(values)
    if h < 0.0:
        # `-H` grows along `-n`: keep the frame, move the corner. A hosted negative box is
        # a pocket whatever the action says (the tool already sends `cut` too).
        u, v, n = basis
        x, y, z = (x + n[0] * h, y + n[1] * h, z + n[2] * h)
        h = -h
        if host_object is not None:
            cut = True
    if host_object is not None:
        return _hosted_box(
            host_object,
            w,
            l,
            h,
            x,
            y,
            z,
            basis,
            cut,
        )
    try:
        if _is_world_frame(basis):
            box = makeBox(w, l, h, x, y, z=z)
        else:
            box = _add_oriented_box(w, l, h, x, y, z, basis)
    except Exception as exc:  # noqa: BLE001 - one bad commit must not break the shell
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": box.Name}


#: The placement frame `Part.makeBox` already builds in.
_WORLD_FRAME = ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))


def _is_world_frame(basis):
    """Whether `basis` is the world `(X, Y, Z)` frame the free-box fast path assumes."""
    return all(
        abs(component - world) <= 1e-12
        for axis, world_axis in zip(basis, _WORLD_FRAME)
        for component, world in zip(axis, world_axis)
    )


def _add_oriented_box(w, l, h, x, y, z, basis):
    """A free box built in a rotated placement frame (an `XZ`, `YZ` or datum workplane).

    `makeBox` is axis-aligned, so it cannot honour the tool's `u`/`v`/`n` when the active
    workplane is not `XY`. The frame is baked into the shape — the same `Part::Feature`
    `makeBox` adds, with an identity placement — so the committed box is the one the strip
    and the ghost showed, on any workplane.
    """
    doc = FreeCAD.ActiveDocument
    if doc is None:
        doc = FreeCAD.newDocument("Unnamed")
    doc.openTransaction("Create Box")
    try:
        box = doc.addObject("Part::Feature", "Box")
        box.Shape = _local_box(w, l, h, x, y, z, basis)
        _add_appearance(box)
        doc.recompute()
        doc.commitTransaction()
    except Exception:
        doc.abortTransaction()
        raise
    return box


class _MakeBoxCommand:
    """``Part_Box`` — add a box to the document."""

    def GetResources(self):
        return {
            "MenuText": "Create Box",
            "ToolTip": "Add a box to the document",
            "Group": "Part",
            "CmdType": "ForEdit",
            # A creation tool: it lives in the split creation pill (`⊕ Box ▾`), never as
            # its own dock button. The category is what the pill's flyout tiers by.
            "FerroCAD_Surface": "creation",
            "FerroCAD_Category": "Solid",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self):
        # Arm the **Box tool**: the pill shows it with its `W`/`L`/`H` strip and `Enter`
        # creates it, so a pointer is optional and the numbers are the input. Search and
        # the app menu still reach this command, which is why it stays registered.
        return {"tool": "box"}


FreeCADGui.addCommand("Part_Box", _MakeBoxCommand())


def _solid_axis(values, index):
    """The unit axis a commit carries *after* its base point, defaulting to world `+Z`.

    The tool sends the placement frame's normal, so a cylinder on a face grows out of that
    face. A shorter (or degenerate) tail is a script or a host that only knows the point,
    and the world axis is what those always meant.
    """
    tail = values[index:]
    if len(tail) < 3:
        return (0.0, 0.0, 1.0)
    nx, ny, nz = (float(component) for component in tail[:3])
    length = math.sqrt(nx * nx + ny * ny + nz * nz)
    if not math.isfinite(length) or length <= 1e-9:
        return (0.0, 0.0, 1.0)
    return (nx / length, ny / length, nz / length)


def _commit_solid(shape, name):
    """Add a created solid as one undoable transaction (the creation tools' commit)."""
    doc = FreeCAD.ActiveDocument
    if doc is None:
        doc = FreeCAD.newDocument("Unnamed")
    doc.openTransaction(f"Create {name}")
    try:
        solid = doc.addObject("Part::Feature", name)
        solid.Shape = shape
        _add_appearance(solid)
        doc.recompute()
        doc.commitTransaction()
    except Exception as exc:  # noqa: BLE001 - one bad commit must not break the shell
        doc.abortTransaction()
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": solid.Name}


def _create_cylinder(values):
    """One `cylinder` commit: radius, height, base point and axis."""
    if len(values) < 5:
        return {"ok": False, "error": "a cylinder needs a radius, a height and a base"}
    radius, height, x, y, z = values[:5]
    if radius <= 0.0 or height <= 0.0:
        return {"ok": False, "error": "a cylinder needs a positive radius and height"}
    try:
        shape = Part.makeCylinder(
            radius, height, pnt=(x, y, z), dir=_solid_axis(values, 5)
        )
    except Exception as exc:  # noqa: BLE001 - one bad commit must not break the shell
        return {"ok": False, "error": str(exc)}
    return _commit_solid(shape, "Cylinder")


def _create_sphere(values):
    """One `sphere` commit: radius and centre. A sphere has no axis to orient."""
    if len(values) < 4:
        return {"ok": False, "error": "a sphere needs a radius and a centre"}
    radius, x, y, z = values[:4]
    if radius <= 0.0:
        return {"ok": False, "error": "a sphere needs a positive radius"}
    try:
        shape = Part.makeSphere(radius, center=(x, y, z))
    except Exception as exc:  # noqa: BLE001 - one bad commit must not break the shell
        return {"ok": False, "error": str(exc)}
    return _commit_solid(shape, "Sphere")


def _create_cone(values):
    """One `cone` commit: base radius, top radius, height, base point and axis.

    `r2 = 0` is a cone; any other pair is a frustum. Both at zero is no solid at all.
    """
    if len(values) < 6:
        return {
            "ok": False,
            "error": "a cone needs two radii, a height and a base",
        }
    r1, r2, height, x, y, z = values[:6]
    if height <= 0.0 or (r1 <= 0.0 and r2 <= 0.0):
        return {"ok": False, "error": "a cone needs a height and at least one radius"}
    try:
        shape = Part.makeCone(
            r1, r2, height, pnt=(x, y, z), dir=_solid_axis(values, 6)
        )
    except Exception as exc:  # noqa: BLE001 - one bad commit must not break the shell
        return {"ok": False, "error": str(exc)}
    return _commit_solid(shape, "Cone")


#: The manipulator id a creating commit carries -> the handler that owns it.
_SOLID_COMMITS = {
    "cylinder": _create_cylinder,
    "sphere": _create_sphere,
    "cone": _create_cone,
}


class _MakePrimitiveCommand:
    """``Part_Cylinder``/``Part_Sphere``/``Part_Cone`` — arm the matching solid tool.

    The three commands differ only in the tool they arm, so they share one class; the
    prototype is ``Part_Box``'s (a pointer is optional, the numbers are the input).
    """

    TOOL = ""
    MENU = ""
    TIP = ""

    def GetResources(self):
        return {
            "MenuText": self.MENU,
            "ToolTip": self.TIP,
            "Group": "Part",
            "CmdType": "ForEdit",
            # A creation tool: it lives in the split creation pill (`⊕ Solid ▾`), never as
            # its own dock button. The category is what the pill's flyout tiers by.
            "FerroCAD_Surface": "creation",
            "FerroCAD_Category": "Solid",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self):
        return {"tool": self.TOOL}


class _MakeCylinderCommand(_MakePrimitiveCommand):
    """``Part_Cylinder`` — arm the cylinder tool (`R`, `H`)."""

    TOOL = "cylinder"
    MENU = "Cylinder"
    TIP = "Place a cylinder: click its base, then type the radius and height"


class _MakeSphereCommand(_MakePrimitiveCommand):
    """``Part_Sphere`` — arm the sphere tool (`R`)."""

    TOOL = "sphere"
    MENU = "Sphere"
    TIP = "Place a sphere: click its centre, then type the radius"


class _MakeConeCommand(_MakePrimitiveCommand):
    """``Part_Cone`` — arm the cone tool (`R1`, `R2`, `H`)."""

    TOOL = "cone"
    MENU = "Cone"
    TIP = "Place a cone: click its base, then type both radii and the height"


FreeCADGui.addCommand("Part_Cylinder", _MakeCylinderCommand())
FreeCADGui.addCommand("Part_Sphere", _MakeSphereCommand())
FreeCADGui.addCommand("Part_Cone", _MakeConeCommand())


# ---------------------------------------------------------------------------
# The boolean and compound commands
# ---------------------------------------------------------------------------
#
# Upstream's `Part_Fuse`/`Part_Cut`/`Part_Common`/`Part_Compound` are thin commands
# over `BOPTools.BOPFeatures` (`Part/Gui/Command.cpp`, `Part/BOPTools/BOPFeatures.py`):
# they police the selection, create one object in one undo step, hide the operands and
# copy the first operand's display attributes. The geometry is the object type's job
# (`Part::MultiFuse` flattens a lone compound; `Part::MultiCommon` honours
# `Behavior`), so nothing here touches shapes.
#
# One deliberate difference: upstream warns before a boolean over non-solids and waits
# for a modal answer. A headless run has to answer for the user, so the command
# proceeds and names the non-solid operands in its status instead of refusing.

_BOOLEAN_COMMANDS = {
    "Part_Fuse": {
        "menu": "Union",
        "tooltip": "Unites the selected shapes",
        "type": "Part::MultiFuse",
        "name": "Fusion",
        "title": "Union",
        "pair": False,
        "verb": "united",
    },
    "Part_Cut": {
        "menu": "Cut",
        "tooltip": "Cuts the second selected shape out of the first",
        "type": "Part::Cut",
        "name": "Cut",
        "title": "Part Cut",
        "pair": True,
        "verb": "cut",
    },
    "Part_Common": {
        "menu": "Intersection",
        "tooltip": "Intersects the selected shapes",
        "type": "Part::MultiCommon",
        "name": "Common",
        "title": "Common",
        "pair": False,
        "verb": "intersected",
    },
}


def _selected_shapes():
    """The selected objects that carry a shape, in selection order, without repeats."""
    objects, seen = [], set()
    for obj in FreeCADGui.Selection.getSelection():
        name = getattr(obj, "Name", None)
        if not name or name in seen:
            continue
        try:
            if obj.Shape is None:
                continue
        except Exception:  # noqa: BLE001 - an object without a Shape is not a candidate
            continue
        seen.add(name)
        objects.append(obj)
    return objects


def _fused_shape_count(objects):
    """How many shapes a fuse would see, following upstream's compound unwrapping.

    `CmdPartFuse::activated` walks into a *lone* compound repeatedly: it counts the
    direct children, then keeps walking while there is exactly one child and that
    child is itself a compound. The object type flattens the same way, so this only
    decides whether the command has enough to work with.
    """
    if len(objects) != 1:
        return len(objects)
    shape = objects[0].Shape
    count = 1
    while count == 1 and shape.ShapeType == "Compound":
        children = shape.childShapes()
        if not children:
            return 0
        count = len(children)
        shape = children[-1]
    return count


def _boolean_refusal(spec, objects):
    """Why the selection cannot run the boolean, or ``None`` when it can."""
    if FreeCAD.ActiveDocument is None:
        return "no active document"
    if spec["pair"]:
        # Upstream's `Part_Cut` is exactly two objects: the first is the base.
        if len(objects) != 2:
            return "select exactly 2 shapes"
        return None
    if _fused_shape_count(objects) < 2:
        where = "select at least 2 shapes"
        if spec["type"] == "Part::MultiFuse":
            where += " (or one compound holding at least two)"
        return where
    return None


def _non_solids(objects):
    """The selected objects whose shape holds no solid."""
    return [
        obj.Name
        for obj in objects
        if not any(child.ShapeType == "Solid" for child in obj.Shape.childShapes())
    ]


def _copy_appearance(target, source):
    """Copy the display attributes upstream's `copy_visual_attributes` copies."""
    for name in ("DisplayMode", "Color"):
        try:
            value = getattr(source, name)
        except Exception:  # noqa: BLE001 - an opened file need not carry them
            continue
        try:
            setattr(target, name, value)
        except Exception:  # noqa: BLE001
            continue


def _create_boolean(spec, objects):
    """Create the boolean over `objects` as one undoable step."""
    doc = FreeCAD.ActiveDocument
    result = None
    doc.openTransaction(spec["title"])
    try:
        result = doc.addObject(spec["type"], spec["name"])
        if spec["pair"]:
            result.Base = objects[0]
            result.Tool = objects[1]
        else:
            result.Shapes = objects
        _add_appearance(result)
        _copy_appearance(result, objects[0])
        doc.recompute()
        # The operands stay in the document (they are the boolean's history) but out
        # of the drawing, the way upstream's `move_input_objects` leaves them.
        for obj in objects:
            try:
                obj.Visibility = False
            except Exception:  # noqa: BLE001
                pass
        doc.commitTransaction()
    except Exception:
        doc.abortTransaction()
        raise
    return result


class _PolylineProxy:
    """A polyline: ``Points``/``Closed`` in, a wire ``Shape`` out.

    A real parametric object rather than a one-shot ``Part::Feature``: writing
    ``Points`` (or ``Closed``) rebuilds the wire on the next recompute, and the
    ``Part::Extrusion`` that links it follows — which is what makes editing the path
    update the pad. The points are world-space, the plane they were drawn on.
    """

    def execute(self, obj):
        points = _polyline_points(list(obj.Points))
        if len(points) < 2:
            obj.Shape = Part.Shape()
            return
        obj.Shape = Part.makePolygon(points, bool(obj.Closed))

    def onDocumentRestored(self, obj):
        self.execute(obj)


def _polyline_points(values):
    """The ``FreeCAD.Vector`` points in a flat ``x, y, z`` list.

    A trailing partial triple is ignored rather than invented: the tool only emits
    complete points, and a hand-edited property should not move a vertex to zero.
    """
    return [
        FreeCAD.Vector(float(values[index]), float(values[index + 1]), float(values[index + 2]))
        for index in range(0, len(values) - 2, 3)
    ]


def _polyline_normal(points):
    """The unit normal of the plane the points span (the extrusion direction).

    The first three non-collinear points define the plane. A straight polyline has
    none, and the world +Z is the only honest guess left; the extrusion then fails
    the same way it would for a profile drawn on a line.
    """
    origin = points[0]
    for index in range(1, len(points) - 1):
        normal = points[index].sub(origin).cross(points[index + 1].sub(origin))
        if normal.Length > 1e-9:
            return normal.normalize()
    return FreeCAD.Vector(0.0, 0.0, 1.0)


def _create_polyline(values):
    """Create the wire and its extrusion from a finished polyline tool commit.

    One named transaction holds both objects, so one undo removes them. The wire
    closes its profile by default — that is what gives the extrusion a face to
    sweep — and is hidden once the solid exists. Editing ``Points``/``Closed`` on
    the wire later rebuilds it, and the linked extrusion follows on recompute.

    An extrusion the kernel refuses does not lose the drawing: the wire is kept,
    the invalid extrusion is removed, and the commit still succeeds.
    """
    if len(values) < 6 or len(values) % 3:
        return {"ok": False, "error": "a polyline needs at least two complete points"}
    points = _polyline_points(values)
    doc = FreeCAD.ActiveDocument
    if doc is None:
        doc = FreeCAD.newDocument("Unnamed")
    doc.openTransaction("Polyline")
    try:
        wire = doc.addObject("Part::FeaturePython", "Polyline", _PolylineProxy(), None)
        wire.addProperty(
            "App::PropertyFloatList", "Points", "Polyline", "World-space vertices"
        )
        wire.addProperty(
            "App::PropertyBool", "Closed", "Polyline", "Close the profile to its start"
        )
        wire.addProperty(
            "App::PropertyLength", "Thickness", "Polyline", "Extrusion height"
        )
        _add_appearance(wire)
        wire.Points = [float(value) for value in values]
        wire.Closed = True
        wire.Thickness = DEFAULT_WIRE_THICKNESS

        extrusion = doc.addObject("Part::Extrusion", f"{wire.Name}_Extrusion")
        extrusion.Base = (wire, [])
        extrusion.DirMode = "Custom"
        extrusion.Dir = _polyline_normal(points)
        extrusion.Solid = True
        extrusion.LengthFwd = float(wire.Thickness)
        _add_appearance(extrusion)
        doc.recompute()
        if _invalid(extrusion):
            # Keep what the user drew; the pad is the part the kernel refused.
            doc.removeObject(extrusion.Name)
            extrusion = None
            doc.recompute()
        else:
            wire.Visibility = False
        if _invalid(wire):
            doc.abortTransaction()
            return {"ok": False, "error": "the polyline could not be built; nothing was added"}
        doc.commitTransaction()
    except Exception as exc:
        doc.abortTransaction()
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": extrusion.Name if extrusion is not None else wire.Name}


class _PolylineCommand:
    """``Part_Polyline`` — draw a polyline on the active workplane and pad it.

    The drawing is the native ``polyline`` tool: clicks place points (snapped to the
    active workplane and its grid), Backspace drops the last, Enter finishes. The
    finished commit creates the wire and its extrusion in one transaction.
    """

    def GetResources(self):
        return {
            "MenuText": "Polyline",
            "ToolTip": "Draw a polyline on the workplane; it is closed and extruded",
            "Group": "Draft",
            "CmdType": "ForEdit",
            "FerroCAD_Surface": "creation",
            "FerroCAD_Category": "Sketch",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self, iMsg=0):
        return {"tool": "polyline"}


FreeCADGui.addCommand("Part_Polyline", _PolylineCommand())


def _plane_frame(points):
    """``(origin, x, y, z)`` of the plane through the points, unit axes.

    The first three non-collinear points define it. A straight polyline has no plane,
    and world XY is the honest fallback (the pad then has nothing to sweep).
    """
    origin = points[0]
    for index in range(1, len(points) - 1):
        normal = points[index].sub(origin).cross(points[index + 1].sub(origin))
        if normal.Length <= 1e-9:
            continue
        normal = normal.normalize()
        along = points[1].sub(origin)
        if along.Length <= 1e-9:
            along = FreeCAD.Vector(1.0, 0.0, 0.0)
        # Orthogonalise: the first segment lies in the plane, but the cross product
        # above is not guaranteed to leave it perpendicular under rounding.
        along = along.sub(
            FreeCAD.Vector(
                normal.x * along.dot(normal),
                normal.y * along.dot(normal),
                normal.z * along.dot(normal),
            )
        )
        along = along.normalize()
        return origin, along, normal.cross(along), normal
    return (
        origin,
        FreeCAD.Vector(1.0, 0.0, 0.0),
        FreeCAD.Vector(0.0, 1.0, 0.0),
        FreeCAD.Vector(0.0, 0.0, 1.0),
    )


def _to_sketch_plane(points):
    """The world points as local ``(u, v)`` on their own plane, plus the frame."""
    frame = _plane_frame(points)
    origin, x_axis, y_axis, _ = frame
    local = []
    for point in points:
        delta = point.sub(origin)
        local.append((delta.dot(x_axis), delta.dot(y_axis)))
    return local, frame


def _create_sketch_polyline(values):
    """Create a constrained sketch from a finished polyline commit and pad it.

    The points are world-space (they were snapped on the active workplane). The
    sketch is built in its own local XY plane and its ``Placement`` puts that plane
    back where the drawing was, so a profile drawn on a face stays on the face —
    and "horizontal" in the autoconstraints means horizontal *in the sketch*.

    One named transaction holds the sketch and the extrusion that links it. The
    profile is closed (the pad needs a face to sweep), the shared vertices get
    ``Coincident`` constraints, and the straight edges get ``Horizontal``/``Vertical``
    where they already are, through the same two-phase autoconstraint pair the
    sketcher exposes. ``solve()`` then leaves only the genuinely free degrees of
    freedom.
    """
    if len(values) < 6 or len(values) % 3:
        return {"ok": False, "error": "a sketch needs at least two complete points"}
    world = _polyline_points(values)
    if world[0].sub(world[-1]).Length > 1e-9:
        world.append(world[0])
    if len(world) < 4:
        return {"ok": False, "error": "a sketch profile needs at least three points"}
    local, (origin, x_axis, y_axis, normal) = _to_sketch_plane(world)

    doc = FreeCAD.ActiveDocument
    if doc is None:
        doc = FreeCAD.newDocument("Unnamed")
    doc.openTransaction("Sketch")
    try:
        sketch = doc.addObject("Sketcher::SketchObject", "Sketch")
        sketch.Placement = FreeCAD.Placement(
            origin, FreeCAD.Rotation(x_axis, y_axis, normal, "ZXY")
        )
        segments = [
            Part.LineSegment(
                FreeCAD.Vector(local[index][0], local[index][1], 0.0),
                FreeCAD.Vector(local[index + 1][0], local[index + 1][1], 0.0),
            )
            for index in range(len(local) - 1)
        ]
        sketch.addGeometry(segments, False)
        sketch.detectMissingPointOnPointConstraints(1e-6)
        sketch.makeMissingPointOnPointCoincident(True)
        sketch.detectMissingVerticalHorizontalConstraints(1e-6)
        sketch.makeMissingVerticalHorizontal(True)
        sketch.solve()

        extrusion = doc.addObject("Part::Extrusion", f"{sketch.Name}_Extrusion")
        extrusion.Base = (sketch, [])
        extrusion.DirMode = "Custom"
        extrusion.Dir = normal
        extrusion.Solid = True
        extrusion.LengthFwd = DEFAULT_WIRE_THICKNESS
        _add_appearance(extrusion)
        doc.recompute()
        if _invalid(extrusion):
            # Keep the sketch the user drew; only the pad the kernel refused goes.
            doc.removeObject(extrusion.Name)
            extrusion = None
            doc.recompute()
        else:
            sketch.Visibility = False
        if _invalid(sketch):
            doc.abortTransaction()
            return {"ok": False, "error": "the sketch could not be built; nothing was added"}
        doc.commitTransaction()
    except Exception as exc:
        doc.abortTransaction()
        return {"ok": False, "error": str(exc)}
    return {"ok": True, "feature": extrusion.Name if extrusion is not None else sketch.Name}


def _dimension_target():
    """The selected sketch edge: ``(sketch, zero-based index, kind, value)``.

    A selection names an edge ``EdgeN`` (1-based, as the shape reports it); the
    sketch's geometry list is index-aligned with that. A circle or arc takes a
    ``Radius`` datum; a straight edge takes the ``Distance`` between its endpoints.
    """
    for item in FreeCADGui.Selection.getSelectionEx():
        sketch = item.Object
        if str(getattr(sketch, "TypeId", "")) != "Sketcher::SketchObject":
            continue
        geometry = list(getattr(sketch, "Geometry", []) or [])
        for name in item.SubElementNames:
            text = str(name)
            if not text.startswith("Edge"):
                continue
            index = int(text[4:]) - 1
            if not 0 <= index < len(geometry):
                continue
            edge = geometry[index]
            curve = getattr(edge, "Curve", None)
            if str(getattr(curve, "TypeId", "")) == "Part::GeomCircle":
                return sketch, index, "Radius", float(curve.Radius)
            return sketch, index, "Distance", float(edge.Length)
    return None


def _add_dimension(sketch, index, kind, value):
    """Add one driving dimension at the value the edge already has."""
    if kind == "Radius":
        constraint = Sketcher.Constraint("Radius", index, value)
    else:
        constraint = Sketcher.Constraint("Distance", index, 1, index, 2, value)
    return sketch.addConstraint(constraint)


class _SketchPolylineCommand:
    """``Sketch_Polyline`` — draw a constrained sketch profile and pad it.

    The drawing is the native ``polyline`` tool under the ``sketch_polyline`` id, so
    the commit says what it is: the edited geometry is a sketch, not a bare wire.
    """

    def GetResources(self):
        return {
            "MenuText": "New sketch",
            "ToolTip": "Draw a closed sketch profile on the workplane and pad it",
            "Group": "Sketch",
            "CmdType": "ForEdit",
            "FerroCAD_Surface": "creation",
            "FerroCAD_Category": "Sketch",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self, iMsg=0):
        return {"tool": "sketch_polyline"}


class _DimensionCommand:
    """``Sketch_Dimension`` — dimension the selected sketch edge at its current value.

    The constraint is driving and starts at the value the edge already has, so adding
    it moves nothing. Changing it is ``setDatum``; the linked pad follows on the next
    recompute.
    """

    def GetResources(self):
        return {
            "MenuText": "Dimension",
            "ToolTip": "Add a driving dimension to the selected sketch edge",
            "Group": "Sketch",
            "CmdType": "ForEdit",
            # Needs a sketch selection rather than a canvas gesture, and its pad is a
            # dialog: a Search-only utility, not a wheel wedge.
            "FerroCAD_Surface": "palette",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and _dimension_target() is not None

    def Activated(self, iMsg=0):
        target = _dimension_target()
        if target is None:
            return {"status": "select a sketch edge to dimension"}
        sketch, index, kind, value = target
        doc = sketch.Document
        doc.openTransaction(f"Dimension {sketch.Name}")
        try:
            position = _add_dimension(sketch, index, kind, value)
            doc.recompute()
            doc.commitTransaction()
        except Exception as exc:
            doc.abortTransaction()
            return {"status": f"dimension failed: {exc}"}
        return {
            "status": "%s on %s.Edge%d = %g; datum %d"
            % (kind, sketch.Name, index + 1, value, position)
        }


FreeCADGui.addCommand("Sketch_Polyline", _SketchPolylineCommand())
FreeCADGui.addCommand("Sketch_Dimension", _DimensionCommand())


class _BooleanCommand:
    """``Part_Fuse`` / ``Part_Cut`` / ``Part_Common`` — one boolean over the selection."""

    def __init__(self, command):
        self.spec = _BOOLEAN_COMMANDS[command]

    def GetResources(self):
        return {
            "MenuText": self.spec["menu"],
            "ToolTip": self.spec["tooltip"],
            "Group": "Part",
            "CmdType": "ForEdit",
            # A combine verb over two or more bodies: a body-context wheel wedge. The
            # three booleans are one `Booleans` wedge that opens them, so a body's ring
            # does not grow a wedge per boolean.
            "FerroCAD_Surface": "radial",
            "FerroCAD_WheelGroup": "Booleans",
            "FerroCAD_Target": "body",
            "FerroCAD_Tone": "additive",
            "FerroCAD_Gate": "body:2",
        }

    def IsActive(self):
        return (
            FreeCAD.ActiveDocument is not None
            and _boolean_refusal(self.spec, _selected_shapes()) is None
        )

    def Activated(self, iMsg=0):
        objects = _selected_shapes()
        refusal = _boolean_refusal(self.spec, objects)
        if refusal is not None:
            return {"status": refusal}
        result = _create_boolean(self.spec, objects)
        status = f"{self.spec['verb']} {len(objects)} shape(s) into {result.Name}"
        loose = _non_solids(objects)
        if loose:
            status += f" (no solid in {', '.join(loose)})"
        return {"status": status}


for _command in _BOOLEAN_COMMANDS:
    FreeCADGui.addCommand(_command, _BooleanCommand(_command))


class _CompoundCommand:
    """``Part_Compound`` — collect the selected shapes into a ``Part::Compound``.

    Upstream adds no display copy and hides nothing here: every operand stays visible
    and the compound joins them. `Links` keeps the selection order and drops repeated
    picks of one object (`CmdPartCompound::activated`).
    """

    def GetResources(self):
        return {
            "MenuText": "Compound",
            "ToolTip": "Compounds the selected shapes",
            "Group": "Part",
            "CmdType": "ForEdit",
            # A document-collection utility with no gesture of its own: Search-only, so
            # the body ring stays the eight wedges the design calls for.
            "FerroCAD_Surface": "palette",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_selected_shapes())

    def Activated(self, iMsg=0):
        objects = _selected_shapes()
        if not objects:
            return {"status": "select at least one shape"}
        doc = FreeCAD.ActiveDocument
        doc.openTransaction("Compound")
        try:
            compound = doc.addObject("Part::Compound", "Compound")
            compound.Links = objects
            _add_appearance(compound)
            doc.recompute()
            doc.commitTransaction()
        except Exception as exc:  # noqa: BLE001 - one transaction, then report
            doc.abortTransaction()
            return {"status": f"compound failed: {exc}"}
        return {"status": f"compounded {len(objects)} shape(s) into {compound.Name}"}


FreeCADGui.addCommand("Part_Compound", _CompoundCommand())


class _SaveDatumPlaneCommand:
    """``App_SaveDatumPlane`` — save the active workplane as a selectable face.

    The plane itself is transient viewport state: the shell reads the live frame and
    calls :func:`add_datum_plane`. A headless run has no viewport, so running the
    command there only reports who owns it.
    """

    def GetResources(self):
        return {
            "MenuText": "Save as datum plane",
            "ToolTip": "Create a selectable plane at the active workplane",
            "Group": "View",
            "CmdType": "ForEdit",
            "FerroCAD_Surface": "workplane",
            "FerroCAD_Parent": "App_Workplane",
            "FerroCAD_Short": "Save WP",
            "FerroCAD_Wheel": True,
            "FerroCAD_WheelGroup": "Workplane",
            "FerroCAD_Target": "body,face",
            "FerroCAD_Tone": "additive",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self):
        return {"status": "save datum plane: the shell owns this command"}


FreeCADGui.addCommand("App_SaveDatumPlane", _SaveDatumPlaneCommand())


# ---------------------------------------------------------------------------
# Sub-element edits: delete and heal
#
# `App_Delete` deletes *objects*. Removing a face or an edge is a shape edit, and it
# is the one removal verb the two-hand loadout names but does not have. The shell
# offers a sub-element selection to the registered delete providers (see
# `FerroCAD.register_delete_provider`); this workbench answers with the kernel path
# below. Everything here is Part-only: no `simplecad` checkout is needed.
# ---------------------------------------------------------------------------


def _without_faces(shape, names):
    """``(shape, closed)`` without the named faces.

    The remaining faces are sewn into a shell and, when that closes, a solid — so
    deleting one face of a box leaves a *surface* (the five faces, honestly) while
    deleting the two halves of a coplanar pair leaves the solid it still is. A body whose
    faces merely *look* closed but do not sew is refused, never written.
    """
    doomed = {int(name[4:]) for name in names if name.startswith("Face") and name[4:].isdigit()}
    if len(doomed) != len(names):
        raise ValueError("only FaceN names can be removed this way")
    keep = [face for index, face in enumerate(shape.Faces, 1) if index not in doomed]
    if not keep:
        raise ValueError("that would remove every face")
    if len(keep) == len(shape.Faces):
        raise ValueError("the shape has no such face")
    shell = Part.makeShell(keep)
    closed = False
    closed_shape = None
    try:
        candidate = Part.Solid(shell)
        if candidate.isValid() and candidate.isClosed():
            closed_shape = candidate
            closed = True
    except Exception:  # noqa: BLE001 - an open shell is the answer, not an error
        closed_shape = None
    result = closed_shape if closed_shape is not None else shell
    try:
        result = result.removeSplitter()
    except Exception:  # noqa: BLE001 - unification is a refinement, not a requirement
        pass
    return result, closed


def _without_edges(shape, names):
    """``shape`` with the named edges gone, by merging the faces across them.

    An edge cannot be *removed* from a body: it is the seam between two faces. What the
    user means is that the seam should not be there, which is exactly what unifying
    coplanar faces does. When nothing merges, the faces are not coplanar and the request
    is refused rather than silently ignored.
    """
    doomed = {int(name[4:]) for name in names if name.startswith("Edge") and name[4:].isdigit()}
    if len(doomed) != len(names):
        raise ValueError("only EdgeN names can be removed this way")
    if len(doomed) >= len(shape.Edges):
        raise ValueError("that would remove every edge")
    unified = shape.removeSplitter()
    if len(unified.Edges) >= len(shape.Edges):
        raise ValueError(
            "those edges join faces that are not coplanar; nothing merged"
        )
    return unified


def _delete_subshape(obj, elements, close, label):
    """Remove ``elements`` from ``obj`` and heal the body, as one transaction.

    ``close`` is the difference between the two verbs this seam serves: **delete**
    accepts an open result (a body minus a face is a surface, and the user can see
    that), while **heal** requires the neighbours to close again — the operation the
    ``HealFaces`` command names.
    """
    faces = [name for name in elements if name.startswith("Face")]
    edges = [name for name in elements if name.startswith("Edge")]
    if not faces and not edges:
        return None
    doc = obj.Document
    doc.openTransaction(label)
    try:
        shape = obj.Shape
        closed = True
        if faces and close and _simplecad_edit is not None:
            # The reference "remove and let the neighbours grow" engine: a pocket's floor
            # and walls taken together heal back to the body they were cut from. Part's
            # own sewing cannot grow a face, so it is the fallback below, not the rule.
            indices = [int(name[4:]) - 1 for name in faces if name[4:].isdigit()]
            if len(indices) != len(faces):
                raise ValueError("only FaceN names can be removed this way")
            shape, _report = _simplecad_edit.remove_faces(shape, indices)
            closed = bool(shape.isClosed())
        elif faces:
            shape, closed = _without_faces(shape, faces)
        if edges:
            shape = _without_edges(shape, edges)
        if close and not closed:
            raise ValueError("those faces leave an opening; the body cannot heal")
        if not shape.isValid():
            raise ValueError("the result is not a valid shape")
        obj.Shape = shape
        doc.recompute()
        if _invalid(obj):
            raise ValueError("the body refused the edit")
        doc.commitTransaction()
    except Exception as exc:  # noqa: BLE001 - one transaction, then report
        doc.abortTransaction()
        return {"ok": False, "status": "%s failed: %s" % (label.lower(), exc)}
    what = ", ".join(faces + edges)
    state = "closed" if closed else "open surface"
    return {"ok": True, "status": "%s: removed %s (%s)" % (label.lower(), what, state)}


def _delete_provider(items):
    """``App_Delete``'s sub-element half: remove the picked faces/edges and heal.

    A feature (``Part::Fillet``/``Part::Chamfer``/``Part::Extrusion``) is declined: its
    sub-elements are its *result*, not an editable body, and the whole-object delete is
    the honest answer there. A multi-object selection is declined for the same reason —
    a sub-element belongs to exactly one body.
    """
    if not any(elements for _, elements in items):
        return None
    if len(items) != 1:
        return None
    obj, elements = items[0]
    if str(getattr(obj, "TypeId", "")) != "Part::Feature":
        return None
    return _delete_subshape(obj, elements, close=False, label="Delete")


FerroCAD.register_delete_provider(_delete_provider)


class _HealFacesCommand:
    """``Part_HealFaces`` — remove the selected faces and close the body again.

    SimpleCAD's ``HealFaces``: deleting a boss, a pocket or a round leaves an opening;
    healing takes the faces away and keeps the result **closed**, refusing when the
    neighbours do not meet. The same kernel path as the sub-element delete, with the
    open result disallowed.
    """

    def GetResources(self):
        return {
            "MenuText": "Heal faces",
            "ToolTip": "Remove the selected faces and close the body again",
            "Group": "Part",
            "CmdType": "ForEdit",
            # A face-context repair: the neighbours grow until the body closes again.
            "FerroCAD_Surface": "radial",
            "FerroCAD_WheelGroup": "Surface",
            "FerroCAD_Target": "face",
            "FerroCAD_Gate": "face:1",
            "FerroCAD_Tone": "structural",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_sub_elements())

    def Activated(self, iMsg=0):
        obj, elements = _sub_elements()
        if obj is None:
            return {"status": "select one body's faces to heal"}
        return _delete_subshape(obj, elements, close=True, label="HealFaces")


class _ChamferCommand:
    """``Part_Chamfer`` — chamfer the selected edges in one step.

    The chamfer is the same feature the scrubber writes (``Part::Chamfer`` through
    :func:`_apply_dress_up`), so the declared grip re-opens it afterwards and the edit
    path does not fork. The distance starts at :data:`_CHAMFER_DISTANCE`; the scrubber's
    numeric row and the grip are where it is tuned, which is why this command needs no
    second field of its own.
    """

    def GetResources(self):
        return {
            "MenuText": "Chamfer",
            "ToolTip": "Chamfer the selected edges (then drag the grip to tune it)",
            "Group": "Part",
            "CmdType": "ForEdit",
            # Slot 3 owns the dress-up: `3 Fillet` and `3 Chamfer` are one hand, so this
            # command is the Search/replay spelling of the same edit, not a wheel wedge
            # (the wheel has one `chamfer` child for a mod that wants it explicitly).
            "FerroCAD_Surface": "palette",
            "FerroCAD_Target": "edge",
            "FerroCAD_Gate": "edge:1",
            "FerroCAD_Tone": "additive",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_selected_edges())

    def Activated(self, iMsg=0):
        obj, edges = _selected_edges()
        if obj is None:
            return {"status": "select one body's edges to chamfer"}
        result = _apply_dress_up(obj, "Chamfer", edges, _CHAMFER_DISTANCE, _CHAMFER_DISTANCE)
        if result.get("ok"):
            return {"status": "chamfered %d edge(s) on %s" % (len(edges), obj.Name)}
        return {"status": "chamfer failed: %s" % result.get("error", "unknown")}


#: The chamfer a command applies before the user tunes it; the probe's floor is the
#: smallest value the scrubber holds, and this is a visible default rather than that.
_CHAMFER_DISTANCE = 1.0


def _sub_elements():
    """``(object, [FaceN…])`` for a one-body sub-element selection, else ``(None, [])``."""
    obj, elements = _one_body_elements()
    faces = [name for name in elements if name.startswith("Face")]
    return (obj, faces) if obj is not None and faces else (None, [])


def _selected_edges():
    """``(object, [EdgeN…])`` for a one-body sub-element selection, else ``(None, [])``."""
    obj, elements = _one_body_elements()
    edges = [name for name in elements if name.startswith("Edge")]
    return (obj, edges) if obj is not None and edges else (None, [])


def _one_body_elements():
    """``(object, elements)`` when the selection names sub-elements of one body."""
    items = [
        (item.Object, tuple(item.SubElementNames or ()))
        for item in FreeCADGui.Selection.getSelectionEx()
    ]
    items = [(obj, elements) for obj, elements in items if elements]
    if not items or len({obj.Name for obj, _ in items}) != 1:
        return None, []
    obj = items[0][0]
    elements = [name for _, names in items for name in names]
    return obj, elements


FreeCADGui.addCommand("Part_HealFaces", _HealFacesCommand())
FreeCADGui.addCommand("Part_Chamfer", _ChamferCommand())


def _sample_parametric():
    """The canonical sample as a builder: parameters, an expression, a filleted box.

    Building it (rather than opening ``Sample.FCStd``) keeps the loaded sample
    copy-on-write: the document has no file name, so Save asks for a destination
    and never writes the bundled asset. The object names and values match the
    checked-in sample.
    """
    document = _sample_document("ParametricSample")

    params = document.addObject("App::FeaturePython", "Params")
    params.addProperty("App::PropertyLength", "Length", "Params", "Input length")
    params.addProperty("App::PropertyEnumeration", "Mode", "Params", "Mode")
    params.Mode = ["Fast", "Accurate"]
    params.Length = 10.0
    params.Mode = "Fast"

    derived = document.addObject("App::FeaturePython", "Derived")
    derived.addProperty("App::PropertyLength", "Result", "Derived", "Computed")
    derived.setExpression("Result", "Params.Length * 2")

    group = document.addObject("App::DocumentObjectGroup", "Group")
    group.addObject(params)

    box = document.addObject("Part::Box", "Box")
    box.Length = box.Width = box.Height = 10.0

    fillet = document.addObject("Part::Fillet", "Fillet")
    fillet.Base = (box, ["Edge1"])
    fillet.Radius = 3.0

    document.recompute()
    return document


register_sample(
    "parametric",
    "Parametric",
    "A filleted box driven by parameters and an expression",
    _sample_parametric,
    ops=3,
    size=(10.0, 10.0, 10.0),
)


def bootstrap(doc_name: str = "Untitled") -> str:
    """Start with an empty document; the Samples pill loads a sample."""
    # Materialise the edition preset under the user's persisted values. The
    # settings facades read that store, so every later command sees the preset.
    FerroCADGui.installAppearancePresets()
    return _base_bootstrap(doc_name)
