"""The workbench commands: ``Sculpt_MakeCage``, ``Sculpt_MakeSkin``, ``Sculpt_NestInBody``, …

The commands are thin, as upstream's are: they police the selection, open one
transaction, call the bundle's creation functions and report what they made. The
object types own the geometry and the document owns the undo, so a command that
fails leaves the document as it was.

They register through ``FreeCADGui.addCommand`` and carry ``Group: "Sculpt"``, so a
workbench switcher — or the shell's command list — separates them from Part's
without knowing the module. Registration is idempotent: importing an app script
twice, or a test following the shell, must not raise upstream's duplicate-id
error.
"""

import FreeCAD
import FreeCADGui

from . import attach, makeSkin, nest
from .objects import is_cage, is_skin

GROUP = "Sculpt"

#: The largest refinement level a command will set (a level-4 box cage is 1 536
#: patches, already a slow rebuild in a debug build).
MAX_LEVELS = 4

MAKE_CAGE = "Sculpt_MakeCage"
EDIT_CAGE = "Sculpt_EditCage"
MAKE_SKIN = "Sculpt_MakeSkin"
NEST_IN_BODY = "Sculpt_NestInBody"
LEVEL_UP = "Sculpt_LevelUp"
LEVEL_DOWN = "Sculpt_LevelDown"
ATTACH_PROXIES = "Sculpt_AttachProxies"


def cages(document):
    return [obj for obj in document.Objects if is_cage(obj)]


def skins(document):
    return [obj for obj in document.Objects if is_skin(obj)]


def _document():
    document = FreeCAD.ActiveDocument
    if document is None:
        raise RuntimeError("no active document")
    return document


def _chosen(predicate):
    return [obj for obj in FreeCADGui.Selection.getSelection() if predicate(obj)]


def _select(*objects):
    FreeCADGui.Selection.clearSelection()
    for obj in objects:
        FreeCADGui.Selection.addSelection(obj)


def _transaction(document, label, build):
    """Run ``build`` inside one named transaction and return its result."""
    document.openTransaction(label)
    try:
        result = build()
        document.recompute()
    except Exception:
        document.abortTransaction()
        raise
    document.commitTransaction()
    return result


def _names(objects):
    return ", ".join(obj.Name for obj in objects)


class _CreateCage:
    """``Sculpt_MakeCage`` — arm the cage placement session.

    The cage is placed like a box: the tool shows its hull as a ghost that follows the
    pointer on the active plane, a click places the corner, `W`/`L`/`H` are the numbers,
    and `Enter` creates it. The commit (`cage`/`create`) carries the size, the corner and
    the placement frame, and :mod:`Sculpt.interaction` builds the cage object from it.
    """

    def GetResources(self):
        return {
            "MenuText": "Create Cage",
            "ToolTip": "Place a box cage and its Catmull-Clark preview",
            "Group": GROUP,
            "CmdType": "ForEdit",
            "FerroCAD_Surface": "creation",
            "FerroCAD_Category": "Mesh",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self):
        # Arm the **cage tool**: the ghost follows the pointer, a click places the
        # corner, `Enter` (or the shared ✓) creates the cage. Nothing is written here,
        # so a cancelled placement leaves the document untouched.
        return {"tool": "cage"}


class _EditCage:
    """``Sculpt_EditCage`` — the cage's mode: handles plus a Levels/Fullness form.

    Selects the cage (or the document's only one), returns ``"hand": "cage"`` so the
    shell arms the cage manipulator as its own hand (without borrowing Push/Pull), and
    returns a **docked** form above the pill bar. The form edits the cage as a whole
    (``Levels``/``Fullness``); its control points, hull edges and faces stay draggable
    on the canvas, so one mode covers whole-cage and per-point edits. The form's
    ``on_accept`` writes both properties in one transaction, and the dialog closes
    after applying.
    """

    def GetResources(self):
        return {
            "MenuText": "Edit Cage",
            "ToolTip": "Handles plus the cage's Levels and Fullness",
            "Group": GROUP,
            "CmdType": "ForEdit",
            # The Mesh pill's family: Create Cage and Edit Cage are the same loadout.
            "FerroCAD_Surface": "creation",
            "FerroCAD_Category": "Mesh",
        }

    def _subject(self):
        """The selected cage, else the document's only one."""
        document = FreeCAD.ActiveDocument
        if document is None:
            return None
        chosen = _chosen(is_cage)
        if chosen:
            return chosen[0]
        available = cages(document)
        return available[0] if len(available) == 1 else None

    def IsActive(self):
        return self._subject() is not None

    def Activated(self):
        document = _document()
        cage = self._subject()
        if cage is None:
            raise RuntimeError("select a cage first")
        _select(cage)

        def apply(values):
            def write():
                cage.Levels = max(
                    0, min(MAX_LEVELS, int(values.get("Levels", cage.Levels)))
                )
                cage.Fullness = min(
                    max(float(values.get("Fullness", cage.Fullness)), 0.0), 1.0
                )

            _transaction(document, "Sculpt cage", write)
            return {
                "status": "cage %s: %d levels, fullness %.2f"
                % (cage.Name, int(cage.Levels), float(cage.Fullness)),
                "object": cage.Name,
            }

        return {
            "status": "editing %s: drag a handle, or set its fullness" % cage.Name,
            "select": cage.Name,
            # A dedicated workbench hand: it arms the cage grip and this form without
            # borrowing the Push/Pull loadout slot.
            "hand": "cage",
            "title": "Edit Cage",
            "accept": "Apply",
            "presentation": "docked",
            "fields": [
                {
                    "name": "Levels",
                    "label": "Levels",
                    "kind": "int",
                    "value": int(cage.Levels),
                    "min": 0,
                    "max": MAX_LEVELS,
                },
                {
                    "name": "Fullness",
                    "label": "Fullness",
                    "kind": "float",
                    "value": float(cage.Fullness),
                    "min": 0.0,
                    "max": 1.0,
                },
            ],
            "on_accept": apply,
        }


class _CreateSkin:
    """``Sculpt_MakeSkin`` — the B-rep a selected cage builds."""

    def GetResources(self):
        return {
            "MenuText": "Create Skin",
            "ToolTip": "Sew a cage into a solid",
            "Group": GROUP,
            "CmdType": "ForEdit",
            "FerroCAD_Surface": "creation",
            "FerroCAD_Category": "Solid",
        }

    def _subject(self):
        """The cage to skin: the selected one, else the document's only one."""
        document = FreeCAD.ActiveDocument
        if document is None:
            return None
        chosen = _chosen(is_cage)
        if chosen:
            return chosen[0]
        available = cages(document)
        return available[0] if len(available) == 1 else None

    def IsActive(self):
        return self._subject() is not None

    def Activated(self):
        document = _document()
        cage = self._subject()
        if cage is None:
            raise RuntimeError("select a cage first")
        skin = _transaction(
            document, "Sculpt skin", lambda: makeSkin(document, "Skin", cage)
        )
        _select(skin)
        if skin.isValid():
            detail = "%d faces, volume %.3f mm^3" % (
                len(skin.Shape.Faces),
                skin.Shape.Volume,
            )
        else:
            detail = "invalid: %s" % skin.getStatusString()
        return {"status": "created %s (%s)" % (skin.Name, detail), "object": skin.Name}


class _NestInBody:
    """``Sculpt_NestInBody`` — cage(s) as support, skin as the base feature."""

    def GetResources(self):
        return {
            "MenuText": "Nest in Body",
            "ToolTip": "Put the selected cage and skin in a PartDesign body",
            "Group": GROUP,
            "CmdType": "ForEdit",
            # A document edit over a selection, not a canvas gesture: Search-only.
            "FerroCAD_Surface": "palette",
        }

    def _subjects(self):
        document = FreeCAD.ActiveDocument
        if document is None:
            return []
        chosen = []
        for obj in FreeCADGui.Selection.getSelection():
            if is_skin(obj):
                # A skin brings its cage: the cage is the reference geometry the
                # solid is built from, so nesting one without the other would
                # leave the body's shape detached from its control hull.
                cage = obj.Cage
                if cage is not None and is_cage(cage) and cage not in chosen:
                    chosen.append(cage)
                chosen.append(obj)
            elif is_cage(obj):
                chosen.append(obj)
        # No selection: the whole bundle in the document, which is what the
        # workbench's single-model workflow expects.
        return chosen or (cages(document) + skins(document))

    def _body(self):
        chosen = _chosen(lambda obj: obj.TypeId == "PartDesign::Body")
        if chosen:
            return chosen[0], False
        for obj in _document().Objects:
            if obj.TypeId == "PartDesign::Body":
                return obj, False
        return None, True

    def IsActive(self):
        return bool(self._subjects())

    def Activated(self):
        document = _document()
        subjects = self._subjects()
        if not subjects:
            raise RuntimeError("select a cage or skin first")
        # Supports first: a base is accepted only while the body holds no solid,
        # so the cages must be in the group before the skin is.
        ordered = [obj for obj in subjects if is_cage(obj)] + [
            obj for obj in subjects if is_skin(obj)
        ]
        body, fresh = self._body()

        def build():
            target = body
            if target is None:
                target = document.addObject("PartDesign::Body", "SculptBody")
            return target, nest(target, *ordered)

        target, roles = _transaction(document, "Sculpt nest", build)
        _select(target)
        summary = ", ".join(
            "%s=%s" % (obj.Name, role) for obj, role in zip(ordered, roles)
        )
        return {
            "status": "nested %s in %s%s"
            % (summary, target.Name, " (new body)" if fresh else ""),
            "body": target.Name,
            "roles": list(roles),
        }


class _Level:
    """The shared ``Sculpt_LevelUp``/``Sculpt_LevelDown`` behaviour."""

    step = 0

    def GetResources(self):
        return {
            "MenuText": "More Levels" if self.step > 0 else "Fewer Levels",
            "ToolTip": "Refine the subdivision" if self.step > 0 else "Coarsen the subdivision",
            "Group": GROUP,
            "CmdType": "View",
        }

    def _subjects(self):
        document = FreeCAD.ActiveDocument
        if document is None:
            return []
        chosen = _chosen(
            lambda obj: is_cage(obj) or (is_skin(obj) and obj.getPropertyByName("Levels"))
        )
        return chosen or (cages(document) + skins(document))

    def IsActive(self):
        return bool(self._subjects())

    def Activated(self):
        document = _document()
        subjects = self._subjects()
        if not subjects:
            raise RuntimeError("select a cage or skin first")

        def build():
            changed = []
            for obj in subjects:
                current = int(obj.getPropertyByName("Levels") or 0)
                level = max(0, min(MAX_LEVELS, current + self.step))
                if level != current:
                    obj.Levels = level
                    changed.append("%s=%d" % (obj.Name, level))
            return changed

        changed = _transaction(document, "Sculpt levels", build)
        return {
            "status": "levels: %s" % (", ".join(changed) if changed else "unchanged")
        }


class _LevelUp(_Level):
    step = 1


class _LevelDown(_Level):
    step = -1


class _AttachProxies:
    """``Sculpt_AttachProxies`` — re-install the proxies after a ``.FCStd`` load."""

    def GetResources(self):
        return {
            "MenuText": "Attach Sculpt Proxies",
            "ToolTip": "Re-attach the cage and skin proxies to the open document",
            "Group": GROUP,
            "CmdType": "View",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self):
        document = _document()
        attached = _transaction(document, "Sculpt attach", lambda: attach(document))
        return {
            "status": "attached: %s"
            % (", ".join(attached) if attached else "nothing to attach"),
            "objects": list(attached),
        }


COMMANDS = (
    (MAKE_CAGE, _CreateCage),
    (EDIT_CAGE, _EditCage),
    (MAKE_SKIN, _CreateSkin),
    (NEST_IN_BODY, _NestInBody),
    (LEVEL_UP, _LevelUp),
    (LEVEL_DOWN, _LevelDown),
    (ATTACH_PROXIES, _AttachProxies),
)


def register():
    """Register every command once; returns the ids that were added now."""
    registered = set(FreeCADGui.listCommands())
    added = []
    for name, factory in COMMANDS:
        if name in registered:
            continue
        FreeCADGui.addCommand(name, factory())
        added.append(name)
    return added
