"""The FerroCAD-only Python API (the extensions upstream FreeCAD does not have).

A mod that imports ``FerroCAD`` declares a FerroCAD dependency; a mod that only
imports ``FreeCAD``/``FreeCADGui`` is written against the upstream surface and
should run there unchanged. The boundary is deliberate and has no aliases: the
names here are **not** available on ``FreeCAD``. See
``docs/developer/architecture/api-namespaces.md``.

This module holds the app-side extension points:

* :data:`Grid` — the semantic grid-settings singleton;
* :data:`Axis` — the semantic axis-cross settings singleton;
* :data:`Gizmo` — the semantic manipulator-gizmo settings singleton;
* :func:`register_display_provider` / :func:`display_mesh` — how a module draws
  its objects;
* :func:`register_interaction_provider` / :func:`interaction` — how a module
  applies a manipulator's commit;
* :func:`register_manipulator_provider` / :func:`manipulator_specs` — how a module
  declares the handles a selection arms;
* :func:`set_parameter_file` / :func:`parameter_file` — which file backs
  ``FreeCAD.ParamGet`` (see ``docs/project/record/tasks/settings-model.md`` S3);
* the **document lifecycle aliases** — ``newDocument``, ``openDocument`` /
  ``open``, ``closeDocument`` and ``setActiveDocument`` delegate to ``FreeCAD``,
  which fires the ``FerroCADGui`` document-observer slot (deactivation happens
  before the document disappears). They are not exported in ``__all__``: their
  names are upstream-shaped, and the slot they reach is the FerroCAD extension.

The document registry, the base value types and the parameters stay on
``FreeCAD``: those are upstream-shaped.
"""

from __future__ import annotations

import re
import sys

import FreeCAD as _FreeCAD

# The process-wide core identity, re-exported for parity with `FreeCAD`.
_kernel_id = _FreeCAD._kernel_id

from ._params import parameter_file, set_parameter_file

# ---------------------------------------------------------------------------
# The semantic capabilities (see FerroCAD._grid, _axis and _gizmo)
# ---------------------------------------------------------------------------


def __getattr__(name):
    # PEP 562: bound lazily so importing FerroCAD stays headless and GUI-free, and
    # so a build without a capability is detected through
    # ``getattr(..., "Grid", None)`` / ``getattr(..., "Axis", None)`` /
    # ``getattr(..., "Gizmo", None)``.
    if name == "Grid":
        from . import _grid

        return _grid.grid()
    if name == "Axis":
        from . import _axis

        return _axis.axis()
    if name == "Gizmo":
        from . import _gizmo

        return _gizmo.gizmo()
    raise AttributeError("module 'FerroCAD' has no attribute '%s'" % name)


# ---------------------------------------------------------------------------
# Module hooks: display and interaction providers
# ---------------------------------------------------------------------------
# A workbench registers how **its** objects are drawn and how a manipulator's
# commit is applied, so the shell never names a module (the shell must serve any
# edition). Upstream puts this on `FreeCADGui` (one `ViewProvider` per object,
# plus commands); until the M5 GUI module exists these two hooks are the minimal
# equivalent. A provider returns `None` for a request it does not own, and the
# next provider is asked.

_DISPLAY_PROVIDERS = []
#: The providers that tessellate a Shape the way the document already could.
_DEFAULT_DISPLAY_PROVIDERS = []
_INTERACTION_PROVIDERS = []
_MANIPULATOR_PROVIDERS = []
# ``provider(obj, element, manipulator)`` → the value range the kernel keeps, or None.
_PROBE_PROVIDERS = []
# ``provider(items)`` → a status dict when it took over a sub-element delete, else None.
_DELETE_PROVIDERS = []


def register_display_provider(provider, default=False):
    """Let ``provider(obj)`` supply the display mesh of a document object.

    The provider returns the tessellation dict of `ferrocad.geom.Tessellation`
    (``positions``, ``triangles``, ``edges``, ``parts``, …) or ``None``. Modules
    register once, when they are imported; registration is idempotent.

    ``default`` marks the provider that tessellates a **Shape-bearing** object the
    way the document itself would — the Part workbench's. A host that can mesh the
    document itself (``DocumentBackend``) asks the script half only for what it
    cannot mesh, so it skips default providers for the objects it already has and
    still asks every other provider, which is how a mod overrides one object's
    mesh without paying for the other nine.
    """
    if provider not in _DISPLAY_PROVIDERS:
        _DISPLAY_PROVIDERS.append(provider)
    if default and provider not in _DEFAULT_DISPLAY_PROVIDERS:
        _DEFAULT_DISPLAY_PROVIDERS.append(provider)


def display_mesh(obj):
    """The display mesh for `obj`, from the first module that claims it."""
    for provider in _DISPLAY_PROVIDERS:
        mesh = provider(obj)
        if mesh is not None:
            return mesh
    return None


def display_mesh_override(obj):
    """A module's own mesh for `obj`, ignoring the default Shape tessellator.

    Called for an object the host already meshed from its `Shape`: a mod that
    deliberately draws it differently still gets its say, while the default
    provider (the one that would re-tessellate the same shape) is skipped.
    """
    for provider in _DISPLAY_PROVIDERS:
        if provider in _DEFAULT_DISPLAY_PROVIDERS:
            continue
        mesh = provider(obj)
        if mesh is not None:
            return mesh
    return None


def display_providers():
    """The display providers registered so far, in registration order.

    A host uses this to tell an edition that **draws its own objects** from the
    geometry-free base script: the first owns the viewport, so an empty document
    has to be an empty view rather than the placeholder the base app shows. It is
    the one part of the registry a host needs, so it is the one part exported
    (the list itself stays private, and a copy is returned).
    """
    return list(_DISPLAY_PROVIDERS)


def register_interaction_provider(provider):
    """Let ``provider(obj, manipulator, action, element, values, host=None)`` apply an edit.

    ``manipulator`` is the registry id of the manipulator that committed
    (``"dress_up"``), ``action`` the operation within it (``"fillet"``,
    ``"chamfer"``), ``element`` the sub-element name (or ``""``), and ``values``
    the numbers in the manipulator's documented order. ``host`` is the body a
    **creating** commit anchored on — ``{"object": <document object>, "element":
    "Face6"}``, or ``None`` on the workplane — so a drawing tool can imprint its
    profile into the face instead of adding an object. The provider returns a dict
    ``{"ok": bool, ...}`` (or ``None`` when it does not own the manipulator). The
    edit itself — creating the feature, wrapping it in a transaction, recomputing —
    belongs to the module, not to the shell.

    A provider that predates ``host`` keeps working: the argument is passed **by name**,
    so a provider whose signature does not take it refuses at the call's binding (no
    positional slot can be captured by accident), and the older five-argument form is
    retried. Only that exact refusal is retried — a ``TypeError`` from inside a provider
    is still reported, not swallowed.
    """
    if provider not in _INTERACTION_PROVIDERS:
        _INTERACTION_PROVIDERS.append(provider)


def interaction(obj, manipulator, action, element="", values=None, host=None):
    """Apply a manipulator commit through the first module that supports it."""
    values = list(values or [])
    for provider in _INTERACTION_PROVIDERS:
        try:
            result = provider(obj, manipulator, action, element, values, host=host)
        except TypeError as exc:
            if not _NO_HOST_ARGUMENT.search(str(exc)):
                raise
            result = provider(obj, manipulator, action, element, values)
        if result is not None:
            return result
    return None


#: CPython's wording when a provider's signature has no ``host`` parameter. Matching on
#: the message is what makes the fallback safe: a ``TypeError`` raised **inside** a
#: provider does not mention the keyword, so it still surfaces instead of being retried.
_NO_HOST_ARGUMENT = re.compile(r"unexpected keyword argument 'host'")


def register_manipulator_provider(provider):
    """Let ``provider(obj, element)`` declare handles for a selection.

    The callback is called **when a selection is armed**, so it must be cheap:
    return a list of declarative handle dicts (the same shape the viewport's
    transport validates in ``crates/ferrocad_gpui/src/manipulators.rs``), or
    ``None``/``[]`` when the module has no handle for this object. The provider
    must not mutate the document or raise; a raised exception is reported and
    the other providers still run. Registration is idempotent.

    The commit half is :func:`register_interaction_provider`: when the user
    drags the handle, its ``action``, ``element`` and value arrive there as
    ``manipulator``, ``action``, ``element`` and ``values``.
    """
    if provider not in _MANIPULATOR_PROVIDERS:
        _MANIPULATOR_PROVIDERS.append(provider)


def manipulator_specs(obj, element=""):
    """The declarative handles every module declares for ``obj``, in order.

    Each provider is called as ``provider(obj, element)``: ``obj`` is the selected
    **document object**, the same one ``register_interaction_provider`` receives, so a
    provider can read its type and its shape. A selection that names no live object is
    ``None``. A provider that
    returns ``None`` or ``[]`` contributes nothing. A provider that raises is
    reported once to stderr and skipped, so one broken mod cannot break the
    shell's selection path; the remaining providers still run.
    """
    specs = []
    for provider in _MANIPULATOR_PROVIDERS:
        try:
            result = provider(obj, element)
        except Exception as exc:  # noqa: BLE001 - a mod must not break selection
            name = getattr(provider, "__name__", repr(provider))
            print(
                "FerroCAD: manipulator provider %s raised: %s" % (name, exc),
                file=sys.stderr,
            )
            continue
        if result is None:
            continue
        if not isinstance(result, (list, tuple)):
            name = getattr(provider, "__name__", repr(provider))
            print(
                "FerroCAD: manipulator provider %s returned %s, expected a list"
                % (name, type(result).__name__),
                file=sys.stderr,
            )
            continue
        specs.extend(result)
    return list(specs)


def register_delete_provider(provider):
    """Let ``provider(items)`` take over a delete the selection asks for.

    ``App_Delete`` is the shell's own edit command: without a provider it removes the
    selected **objects**, which is all a kernel-free build can do. A workbench that can
    edit shape adds a provider here and answers for a **sub-element** selection —
    ``Face6``/``Edge3`` — where deleting means removing geometry from the body and
    healing the result, not removing the object.

    ``items`` is ``[(object, (sub_element_name, …)), …]`` for the current selection.
    The provider returns ``{"status": …}`` (the command's answer) when it handled the
    delete, or ``None`` to defer — in which case the shell removes the objects as it
    always has. It must open and close exactly one transaction itself, and must not
    raise (a raised exception is reported and the next provider still runs).
    Registration is idempotent.
    """
    if provider not in _DELETE_PROVIDERS:
        _DELETE_PROVIDERS.append(provider)


def delete_selection(items, remove_objects):
    """Apply a delete through the first module that owns the selection.

    ``remove_objects`` is the shell's own whole-object delete, called only when no
    provider claims the selection. This is deliberately a *callback* rather than a
    return value: the shell owns that path and the provider has no business running it.
    """
    for provider in _DELETE_PROVIDERS:
        try:
            result = provider(items)
        except Exception as exc:  # noqa: BLE001 - one bad provider must not block a delete
            name = getattr(provider, "__name__", repr(provider))
            print(
                "FerroCAD: delete provider %s raised: %s" % (name, exc),
                file=sys.stderr,
            )
            continue
        if result is not None:
            return result
    return remove_objects()


def register_manipulator_probe(provider):
    """Let ``provider(obj, element, manipulator)`` answer for the kernel's side.

    The shell derives a conservative range from the tessellation, so this is where a
    module answers the sharper questions about a manipulator's operation:

    * ``values`` — the operation the selection **already** carries (an existing
      extrusion's length, an existing fillet's radius). The handle opens at that value
      and a commit edits the feature instead of adding one.
    * ``min`` / ``max`` — the range the kernel actually completes. The shell clamps a
      dragged or typed value to it, so a value the kernel would reject never reaches a
      commit.
    * ``note`` — a short explanation for the record and the console.

    Return ``{"values": [float], "min": float|None, "max": float|None, "note": str}``
    (every key optional), or ``None`` when the module does not own that manipulator.

    Keep the probe cheap: it runs once per arming (when the handle appears on a
    selection), not per frame, and the host caches the answer until the shape changes.
    Registration is idempotent.
    """
    if provider not in _PROBE_PROVIDERS:
        _PROBE_PROVIDERS.append(provider)


def manipulator_probe(obj, element="", manipulator=""):
    """The first module's answer for ``(obj, element, manipulator)``, or ``None``.

    A provider that raises is reported to stderr and skipped, so one broken probe cannot
    make the numeric row unusable; the remaining providers still run.
    """
    for provider in _PROBE_PROVIDERS:
        try:
            result = provider(obj, element, manipulator)
        except Exception as exc:  # noqa: BLE001 - a probe must not break the row
            name = getattr(provider, "__name__", repr(provider))
            print(
                "FerroCAD: probe provider %s raised: %s" % (name, exc),
                file=sys.stderr,
            )
            continue
        if result is not None:
            return result
    return None


# ---------------------------------------------------------------------------
# Document lifecycle
#
# ``FreeCAD.newDocument`` / ``openDocument`` / ``closeDocument`` /
# ``setActiveDocument`` are the upstream-shaped calls and own the lifecycle: the
# App facade fires the ``FerroCADGui`` document-observer slot (without importing
# the GUI layer in a headless session). These names stay as the app-side aliases
# scripts and the shell already use; only ``closeDocument`` differs, returning
# whether the document was open where ``FreeCAD`` raises. They are not in
# ``__all__`` because the names are upstream-shaped and ``FerroCADGui`` owns the
# extension; see ``docs/developer/architecture/api-namespaces.md``.
# ---------------------------------------------------------------------------


def newDocument(name=None, hidden=False, temp=False):
    """Alias for :func:`FreeCAD.newDocument` (the lifecycle lives there)."""
    return _FreeCAD.newDocument(name, hidden, temp)


def openDocument(path, hidden=False, temporary=False):
    """Alias for :func:`FreeCAD.openDocument`."""
    return _FreeCAD.openDocument(path, hidden, temporary)


def open(name, hidden=False, temporary=False):
    """Upstream's ``FreeCAD.open`` alias, with the same lifecycle."""
    return openDocument(name, hidden, temporary)


def closeDocument(name):
    """Close a document; ``False`` when it was not open (``FreeCAD`` raises)."""
    if _FreeCAD.getDocument(name) is None:
        return False
    _FreeCAD.closeDocument(name)
    return True


def setActiveDocument(name):
    """Alias for :func:`FreeCAD.setActiveDocument`."""
    _FreeCAD.setActiveDocument(name)


# ---------------------------------------------------------------------------
# Host events (the mod-events contract)
# ---------------------------------------------------------------------------

#: The fixed event ids the host can emit. A mod cannot invent one; adding an id is a
#: change to the host, not a name a workbench may pick.
EVENTS = (
    "document.edited",
    "document.recomputed",
    "selection.changed",
    "transform.committed",
)

#: ``(ids, handler)`` in registration order.
_event_handlers = []
#: Handlers already reported for raising, so one bad mod is not logged every event.
_event_reported = set()
#: One ``(event_id, repr(error))`` per handler that raised, recorded once.
_event_errors = []


def events():
    """The event ids :func:`subscribe` accepts, in the host's order."""
    return list(EVENTS)


def subscribe(ids, handler):
    """Observe host events.

    ``ids`` is one id or a sequence of them; ``handler`` is called with one dict per
    event — ``{"id": ..., "payload": {...}}`` flattened into one mapping — **after**
    the host state is consistent. It runs on the UI thread: observe and schedule, do
    not block. A raising handler is reported once and stays subscribed, so a mod can
    fix itself without losing the subscription.
    """
    wanted = (ids,) if isinstance(ids, str) else tuple(ids)
    unknown = [value for value in wanted if value not in EVENTS]
    if unknown:
        raise ValueError(
            "unknown event id(s): %s" % ", ".join(repr(value) for value in unknown)
        )
    _event_handlers.append((wanted, handler))


def _dispatch_event(event):
    """Run the subscribers for one host event (called by the shell bridge)."""
    event_id = event.get("id")
    for wanted, handler in list(_event_handlers):
        if event_id not in wanted:
            continue
        message = {"id": event_id, **(event.get("payload") or {})}
        try:
            handler(message)
        except Exception as error:  # a mod must not break the host
            if id(handler) not in _event_reported:
                _event_reported.add(id(handler))
                _event_errors.append((event_id, repr(error)))


__all__ = [
    "Grid",
    "Axis",
    "Gizmo",
    "register_display_provider",
    "display_mesh",
    "display_providers",
    "register_interaction_provider",
    "interaction",
    "register_manipulator_provider",
    "manipulator_specs",
    "register_manipulator_probe",
    "manipulator_probe",
    "register_delete_provider",
    "delete_selection",
    "set_parameter_file",
    "parameter_file",
    "events",
    "subscribe",
]
