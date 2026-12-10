"""App-shell script for **FerroCAD: Sculpt**.

The Sculpt edition is the Parametric composition plus the bundle in
``python/Sculpt``: the same shell data surface, the same Part display and
interaction providers, and a command set for the cage workflow. Re-exporting
``ferrocad_parametric`` rather than copying it keeps one definition of "how a
Part object is drawn and edited" — a `Part::FeaturePython` skin is a Part object,
so it needs exactly those hooks.

What this script adds:

* the seven commands from ``Sculpt.commands`` (``Sculpt_MakeCage``,
  ``Sculpt_EditCage``, ``Sculpt_MakeSkin``, ``Sculpt_NestInBody``,
  ``Sculpt_LevelUp``, ``Sculpt_LevelDown``, ``Sculpt_AttachProxies``), grouped
  under ``"Sculpt"``;
* a sculpted sample beside the canonical one, so the edition opens on the
  workflow rather than on an empty view: a 30 mm box cage at x = 40, its skin as
  a body's base feature, in `Sample` as ``SculptCage``/``SculptSkin``/``SculptBody``.

The GUI half of the cage interaction is the edition's own manipulator
(``ferrocad_sculpt::cage_manipulator``): one grip with a handle per control point,
per hull edge and per cage face, contributed from ``main`` exactly as the
Parametric edition contributes the dress-up and push/pull manipulators. The
display and interaction providers below are the script halves of that contract:
they publish the handles and apply ``cage_point``/``cage_edge``/``cage_face`` in
one transaction each.

The shell imports this module by name (the edition's ``HostConfig.entry_module``),
so it must re-export every entry point the shell calls.
"""

from __future__ import annotations

import FreeCAD

# The shell's data functions (`bootstrap`, `model_tree`, `properties`,
# `set_property`, `evaluate`, `stage_meshes`, `interaction`, ...) and the Part
# providers/commands all arrive through the Parametric script.
from ferrocad_parametric import *  # noqa: F401,F403
from ferrocad_parametric import bootstrap as _parametric_bootstrap
from ferrocad_shell import _sample_document

import FerroCAD
import Sculpt
import Sculpt.commands
import Sculpt.display
import Sculpt.interaction

#: The demo objects this edition adds to the canonical sample.
SAMPLE_CAGE = "SculptCage"
SAMPLE_SKIN = "SculptSkin"
SAMPLE_BODY = "SculptBody"

#: The demo cage's side and offset (beside the sample's filleted box).
SAMPLE_SIZE = 30.0
SAMPLE_OFFSET = (40.0, 0.0, 0.0)


def bootstrap(doc_name: str = "Untitled") -> str:
    """Start with an empty document; the Samples pill offers the Sculpt sample."""
    return _parametric_bootstrap(doc_name)


def _build_sculpt(document):
    """Build the cage/skin/body bundle into `document`."""
    points, faces = Sculpt.box_cage(
        SAMPLE_SIZE, SAMPLE_SIZE, SAMPLE_SIZE, origin=SAMPLE_OFFSET
    )
    cage = Sculpt.makeCage(document, SAMPLE_CAGE, points, faces, levels=2)
    skin = Sculpt.makeSkin(document, SAMPLE_SKIN, cage)
    body = document.addObject("PartDesign::Body", SAMPLE_BODY)
    Sculpt.nest(body, cage, skin)
    document.recompute()
    return [cage.Name, skin.Name, body.Name]


def _sample_sculpt():
    """The clean Sculpt sample: a cage, its skin and the body that nests them.

    No parametric box or fillet: the Sculpt edition's sample is the bundle itself, so
    a new cage is placed beside the cage it is demonstrating rather than beside an
    unrelated primitive. The sample is built, not opened, so it has no file name.
    """
    document = _sample_document("SculptSample")
    _build_sculpt(document)
    return document


def seed_sample():
    """Seed the **already-open** document, for the browser's read-only host.

    The RustPython host opens the canonical sample itself and calls this hook; the
    native host starts on an empty ``Untitled`` and builds the sample through
    :func:`_sample_sculpt` instead. Safe to call twice: the guard reads the document.
    """
    document = FreeCAD.ActiveDocument
    if document is None or document.getObject(SAMPLE_CAGE) is not None:
        return []
    document.openTransaction("Sculpt sample")
    try:
        names = _build_sculpt(document)
        document.commitTransaction()
    except Exception:
        document.abortTransaction()
        raise
    return names


register_sample(
    "sculpt",
    "Sculpt",
    "A cage, its Catmull-Clark skin and the body that nests them",
    _sample_sculpt,
    ops=4,
    size=(30.0, 30.0, 30.0),
)


# The command surface is part of importing the edition, as it is for Parametric.
Sculpt.commands.register()
# The cage grip's two halves: the display hook publishes the control points as stage
# vertices (`Point0`…), and the interaction hook applies `cage_point/move`. Both are
# idempotent and both defer to the Parametric hooks for everything else.
FerroCAD.register_display_provider(Sculpt.display.cage_display)
FerroCAD.register_interaction_provider(Sculpt.interaction.interaction)
