"""App-shell helpers used by the FerroCAD shell library.

The shell drives the document model **only** through these functions, so the
shell is a client of the same public ``FreeCAD`` API a workbench would use.
Most entry points return a JSON string the Rust side deserialises. The exception is
:func:`stage_meshes_typed`, which hands the same rows over as Python objects because
serializing a tessellation costs more than reading it.
"""

from __future__ import annotations

import contextlib
import io
import json
import pathlib
import struct
import sys
import traceback

import FreeCAD
import FreeCADGui
import FerroCAD
import FerroCADGui
# The property pane's rules (kind, text, coercion) live in the engine, so the
# browser host and this one cannot drift.
import ferrocad as _fc

# The namespace the console evaluates in; populated by :func:`bootstrap`.
_NAMESPACE: dict = {}

#: The samples an edition offers, in registration order. The shell's Samples pill
#: lists them and asks the backend to build the selected one.
#:
#: A sample is a **builder**, not a file: it creates a fresh document, so the loaded
#: sample has no file name and Save asks where to write instead of overwriting the
#: bundled asset. The app script registers its edition's samples at import time.
_SAMPLES: list = []

# Beyond the model, the shell asks for the pieces the UI needs: the tessellated
# shapes to draw (:func:`stage_meshes`), the document edit a manipulator commit
# produces (:func:`interaction`), the workbench actions (:func:`commands`,
# :func:`run_command`), and both halves of the selection (:func:`set_selection`
# pushes the shell's selection down, :func:`take_selection_requests` drains what a
# script asked for back). All go through the FerroCAD module hooks or
# ``FreeCADGui``/``FerroCADGui``, so this script names no workbench.

# The synthetic settings root. It is not a document: ``/`` is illegal in a
# FreeCAD object name, so ``Settings/<Feature>`` cannot collide with one.
_SETTINGS_ROOT = "Settings"
_SETTINGS_TYPE = "FerroCAD::Settings"

# Presentation-wide preferences live under the view group, next to the other
# settings the shell owns (a GPU adapter belongs to the shell, not a mod).
_VIEW_PREFERENCES = "User parameter:BaseApp/Preferences/View"
_GPU_ADAPTER_SETTING = "GpuAdapter"
_GPU_ADAPTER_FORMS = '"auto", "backend:vulkan|gl|metal|dx12", or "adapter:<name substring>"'
_GPU_BACKENDS = ("vulkan", "gl", "metal", "dx12")


def _json(payload) -> str:
    return json.dumps(payload)


def hello() -> str:
    """A first console line, proving the interpreter is live."""
    version = ".".join(FreeCAD.Version()[:3])
    return f"hello from Python {version} — FreeCAD backend: {FreeCAD.backend}"


def gpu_adapter() -> str:
    """The persisted viewport GPU adapter setting (``auto`` by default).

    The shell reads this when it creates the viewport, never per frame, and
    parses it with ``ferrocad_wgpu::AdapterChoice``. It is a plain string rather
    than JSON: the bridge extracts this one value directly. The value lives in
    ``User parameter:BaseApp/Preferences/View`` so it survives a restart through
    the same file-backed parameter store as the other view settings.
    """
    return FreeCAD.ParamGet(_VIEW_PREFERENCES).GetString(_GPU_ADAPTER_SETTING, "auto")


def _gpu_adapter_ok(value: str) -> bool:
    """Whether ``value`` has the shape the Rust parser accepts.

    This is deliberately the same light grammar the parser enforces (a prefix
    and a non-empty remainder), so the panel can report an obvious mistake
    instead of persisting a value that would only fall back to ``auto`` on the
    next boot. The Rust side remains the authority for the final choice.
    """
    lowered = value.lower()
    if lowered == "auto":
        return True
    if lowered.startswith("backend:"):
        return lowered[len("backend:"):].strip() in _GPU_BACKENDS
    if lowered.startswith("adapter:"):
        return bool(value[len("adapter:"):].strip())
    return False


def _gpu_adapter_error(value: str) -> str:
    return f"invalid GPU adapter setting {value!r}; use {_GPU_ADAPTER_FORMS}"


def set_gpu_adapter(payload_json: str) -> str:
    """Persist the viewport's GPU adapter choice from the Dev Tools panel.

    The payload is ``{"value": "adapter:Llvm"}``. The accepted grammar is
    ``auto``, ``backend:vulkan|gl|metal|dx12``, or ``adapter:<name substring>``;
    the value is trimmed and stored. A malformed payload, an empty value or an
    unrecognised form is **reported, never raised**: the shell calls this across
    the interpreter boundary and shows the error in the panel's status line.
    Returns ``{"ok": bool, "value": str, "error": str}``.
    """
    try:
        payload = json.loads(payload_json)
        value = payload.get("value")
    except Exception as exc:  # noqa: BLE001 - a bad payload is a result, not a crash
        return _json({"ok": False, "value": "", "error": str(exc)})

    if not isinstance(value, str):
        return _json(
            {
                "ok": False,
                "value": "",
                "error": f"GPU adapter setting must be a string; use {_GPU_ADAPTER_FORMS}",
            }
        )

    value = value.strip()
    if not value or not _gpu_adapter_ok(value):
        return _json({"ok": False, "value": "", "error": _gpu_adapter_error(value)})

    FreeCAD.ParamGet(_VIEW_PREFERENCES).SetString(_GPU_ADAPTER_SETTING, value)
    return _json({"ok": True, "value": value, "error": ""})


def _run_workbench_script(name, script, source, path, loaded, errors):
    """Execute one workbench script and record it: loaded, or its traceback.

    Shared by the filesystem loader and the pack loader, so a ``mods/`` tree and a
    fetched pack report the same thing for the same script — the isolation rule (one
    broken workbench does not take down the app) lives in one place.
    """
    namespace = {"__file__": path, "__name__": f"{name}.{script[:-3]}"}
    try:
        exec(compile(source, path, "exec"), namespace)
        loaded.append(f"{name}/{script}")
    except Exception as exc:
        # A report with no text hides the cause and makes every failure read the same.
        # RustPython's frozen pylib answers "" from `format_exc()`, so fall back to the
        # exception's own line — the one thing every engine can always give.
        detail = traceback.format_exc()
        if not detail.strip():
            detail = "%s: %s" % (type(exc).__name__, exc)
        errors.append(
            {
                "workbench": name,
                "script": script,
                "traceback": detail,
            }
        )


def load_workbenches(dirs_json: str = "[]") -> str:
    """Best-effort workbench loading.

    For every ``<dir>/<Workbench>/Init.py`` and ``InitGui.py`` the script is
    executed — and likewise for a ``<dir>`` that is itself a workbench, which is what
    ``--addons mods/GridOverlay`` passes. A failure is **recorded, not raised**: one
    broken workbench must not take down the app (FreeCAD isolates them the same way).
    Returns JSON with the scripts that loaded and the tracebacks that did not.
    """
    import os

    def is_workbench(directory: str) -> bool:
        """Whether ``directory`` is itself a workbench, not one holding them."""
        return any(
            os.path.isfile(os.path.join(directory, script))
            for script in ("Init.py", "InitGui.py")
        )

    try:
        dirs = json.loads(dirs_json)
    except Exception:
        dirs = []

    loaded = []
    errors = []
    for root in dirs:
        if not os.path.isdir(root):
            continue
        # A root may be one workbench (`--addons mods/GridOverlay`) or a directory of
        # them (`mods/`). The Rust scanners apply the same rule, so a selected mod set
        # means the same thing to the host derivation, this loader and the bundles.
        if is_workbench(root):
            packages = [(os.path.basename(os.path.normpath(root)), root)]
        else:
            packages = [
                (name, os.path.join(root, name))
                for name in sorted(os.listdir(root))
                if os.path.isdir(os.path.join(root, name))
            ]
        for name, workbench_dir in packages:
            for script in ("Init.py", "InitGui.py"):
                path = os.path.join(workbench_dir, script)
                if not os.path.isfile(path):
                    continue
                try:
                    with open(path, encoding="utf-8") as handle:
                        source = handle.read()
                except Exception:
                    errors.append(
                        {
                            "workbench": name,
                            "script": script,
                            "traceback": traceback.format_exc(),
                        }
                    )
                    continue
                _run_workbench_script(name, script, source, path, loaded, errors)
    return _json({"loaded": loaded, "errors": errors})


def load_workbench_sources(payload_json: str = "[]") -> str:
    """Load workbench scripts **from data**: a fetched mod pack, with no filesystem.

    Each entry is ``{"name": "Fasteners", "script": "InitGui.py", "source": "…",
    "path": "…"}``; ``path`` is optional and only labels a traceback, defaulting to
    ``<name>/<script>``. The exec, isolation and error rules are
    :func:`load_workbenches`' own (see :func:`_run_workbench_script`), so a host that
    reads a ``mods/`` tree and one that fetches a pack report the same thing for the
    same script.

    This is the browser's loader. ``wasm32`` has no ``os`` and the page has no tree to
    scan, but it can ``fetch``: the host decodes the pack and hands these entries here,
    in the order the pack lists them (``Init.py`` then ``InitGui.py`` per workbench). A
    malformed entry is skipped and a raising script is recorded — the pack half of "one
    broken workbench must not cost the window". See
    ``docs/project/tasks/backend-parity.md`` B19.
    """
    try:
        entries = json.loads(payload_json)
    except Exception:
        entries = []

    loaded = []
    errors = []
    for entry in entries:
        try:
            name = str(entry.get("name") or "")
            script = str(entry.get("script") or "")
            source = str(entry.get("source") or "")
            path = str(entry.get("path") or f"{name}/{script}")
        except Exception:
            continue
        if not name or not script:
            continue
        _run_workbench_script(name, script, source, path, loaded, errors)
    return _json({"loaded": loaded, "errors": errors})


def bootstrap(doc_name: str = "Untitled") -> str:
    """Start with an empty document and report host status.

    The startup document is deliberately empty: the edition's Samples pill (or
    ``--open``/``--sample``) chooses what to load. A default sample here would make
    the window's first state a document the user did not ask for, and an edition's
    demo objects would have to be seeded into it.
    """
    # A dialog token belongs to the document that requested it: opening a fresh
    # document drops any callback still waiting for the old one.
    FreeCADGui._cancel_all()
    # The lifecycle entry point fires the document observers, so a provider detaches
    # its per-document effects before the old document disappears.
    if FreeCAD.getDocument(doc_name) is not None:
        FerroCAD.closeDocument(doc_name)
    doc = FreeCAD.newDocument(doc_name)

    _NAMESPACE.clear()
    _NAMESPACE.update({"FreeCAD": FreeCAD, "App": FreeCAD, "doc": doc})

    return _json(
        {
            "version": ".".join(FreeCAD.Version()[:3]),
            "backend": FreeCAD.backend,
            "document": doc.Name,
        }
    )


def register_sample(
    sample_id: str,
    label: str,
    description: str,
    build,
    *,
    ops: int = 0,
    size=None,
) -> None:
    """Offer a sample in the shell's Samples popover.

    ``build`` takes no arguments, creates a **new** document with ``_sample_document``
    (or ``FreeCAD.newDocument``), fills it, and returns the document. The app script
    calls this at import time; a later registration with the same id replaces the
    earlier one. The base script registers none, so the base app's pill is empty.

    ``ops`` is the number of operations the sample performs and ``size`` the sample's
    bounding box in millimetres. Both are declared here rather than measured, so the
    popover can show them and draw the preview wireframe **without building the sample**
    (the selection is a cheap wireframe, not a kernel rebuild).
    """
    _SAMPLES[:] = [entry for entry in _SAMPLES if entry["id"] != sample_id]
    _SAMPLES.append(
        {
            "id": sample_id,
            "label": label,
            "description": description,
            "ops": int(ops),
            "size": [float(value) for value in (size or (0.0, 0.0, 0.0))][:3],
            "build": build,
        }
    )


def samples() -> str:
    """The registered samples as JSON, in registration order."""
    return _json(
        [
            {
                "id": entry["id"],
                "label": entry["label"],
                "description": entry["description"],
                "ops": entry["ops"],
                "size": entry["size"],
            }
            for entry in _SAMPLES
        ]
    )


def load_sample(sample_id: str) -> str:
    """Build one registered sample in a new document and make it active.

    Returns the ``OpenedDocument`` shape the shell already reads
    (``{"document": …, "objects": …}``). An unknown id is an error; a builder that
    raises is reported through the interpreter's traceback.
    """
    for entry in _SAMPLES:
        if entry["id"] == sample_id:
            document = entry["build"]()
            # A freshly loaded sample is the draft's starting point, not a user edit:
            # mark it clean so opening another sample does not trigger the dirty guard.
            mark_saved = getattr(document, "markSaved", None)
            if callable(mark_saved):
                mark_saved()
            # Keep the console's convenience name pointing at the document the user
            # now sees; `bootstrap`'s `doc` named the placeholder the sample replaced.
            _NAMESPACE["doc"] = document
            _NAMESPACE.setdefault("FreeCAD", FreeCAD)
            _NAMESPACE.setdefault("App", FreeCAD)
            return _json(
                {"document": document.Name, "objects": len(document.Objects)}
            )
    raise RuntimeError("no sample %r" % sample_id)


def _sample_document(name: str):
    """A named document for a sample, **replacing** the active document.

    The card's `Open` is a document replacement, not a switch: the draft it replaces
    is closed first (the shell's dirty guard has already confirmed it has no unsaved
    edits), so the tree never accumulates a sample beside the draft. The new document
    has no file name, which is what makes a sample's Save prompt for a destination.
    """
    current = FreeCAD.ActiveDocument
    if current is not None:
        FerroCAD.closeDocument(current.Name)
    return FreeCAD.newDocument(name)


def _sample_empty():
    """A blank ``Untitled`` document — the catalog's "start over" row."""
    return _sample_document("Untitled")


register_sample(
    "empty",
    "Empty",
    "A blank Untitled document",
    _sample_empty,
    ops=0,
    size=(0.0, 0.0, 0.0),
)


def _active_doc():
    doc = FreeCAD.ActiveDocument
    if doc is None:
        raise RuntimeError("no active document")
    return doc


def open_document(path: str) -> str:
    """Open a saved document and make it active (the ``--open`` path).

    The source can be a native FerroCAD document or a ``.FCStd`` written by this
    tree. Returns the opened document's name and object count; the shell reads
    ``model_tree`` and ``stage_meshes`` after this, exactly as it does after a
    normal bootstrap.
    """
    doc = FreeCAD.open(path)
    # Keep the console's convenience name pointing at the document the viewer shows;
    # the bootstrap sample is closed by `open_startup_document` right after this.
    _NAMESPACE["doc"] = doc
    _NAMESPACE.setdefault("FreeCAD", FreeCAD)
    _NAMESPACE.setdefault("App", FreeCAD)
    return _json({"document": doc.Name, "objects": len(doc.Objects)})


def save_document(path: str) -> str:
    """Save the active document to ``path`` (the shell picked it).

    ``saveAs`` is FreeCAD's own verb: the suffix selects the serializer
    (``.FCStd`` upstream, ``.ferrocad`` native) and the file name is recorded, so a
    later save goes back to the same file.
    """
    doc = _active_doc()
    doc.saveAs(path)
    return _json({"ok": True})


def close_document(name: str) -> str:
    """Close a document by name.

    Used to drop the bootstrap sample after ``--open`` has made the requested
    document active. The lifecycle call fires the document observers, so a
    provider detaches its per-document effects.
    """
    FerroCAD.closeDocument(name)
    return _json({"ok": True})


def activate_document(name: str) -> str:
    """Make one open document active: the host bridge's verb.

    Activation is a lifecycle the Gui app observes: ``deactivated`` on the outgoing
    document, ``activated`` on the incoming one. ``FreeCAD.setActiveDocument`` is
    what fires both, so a switch from the tree and a switch from the console are one
    event, and a provider detaches and attaches its per-document effects.

    Returns ``{"ok": bool, "error": str}``. An unknown name is reported, never
    raised: the shell calls this across the interpreter boundary.
    """
    try:
        FreeCAD.setActiveDocument(name)
    except Exception as exc:  # noqa: BLE001 - a bad name is a result, not a crash
        return _json({"ok": False, "error": str(exc)})
    active = FreeCAD.activeDocument()
    if active is None or active.Name != name:
        return _json({"ok": False, "error": "no document %r" % name})
    return _json({"ok": True, "error": ""})


def model_tree() -> str:
    """Documents and their objects, for the inspector pane.

    A synthetic ``Settings`` root comes first when at least one provider feature
    is registered. It is **not** a document: it holds one
    ``Settings/<Feature>`` node per feature, whose rows are the active
    provider's schema (see :func:`properties`). With nothing registered there is
    nothing to configure, so the list is exactly the documents.

    Exactly one document carries ``active``: the shell follows it for the title, the
    save name and the pane refresh, so a switch from the tree is the same event as
    ``FreeCAD.setActiveDocument``.
    """
    docs = []
    settings = _settings_root()
    if settings["objects"]:
        docs.append(settings)
    active = FreeCAD.activeDocument()
    active_name = active.Name if active is not None else None
    for name in FreeCAD.listDocuments():
        doc = FreeCAD.getDocument(name)
        if doc is None:
            continue
        objects = [
            {"name": obj.Name, "label": obj.Label, "type": obj.TypeId}
            for obj in doc.Objects
        ]
        # The RustPython binding has no transaction-name getters yet; an empty
        # history is the honest answer there, and the document half renders the
        # documents anyway (this function only contributes the Settings root).
        docs.append(
            {
                "name": doc.Name,
                "label": doc.Label,
                "active": doc.Name == active_name,
                "objects": objects,
                "undo_names": list(getattr(doc, "UndoNames", [])),
                "redo_names": list(getattr(doc, "RedoNames", [])),
                "modified": bool(getattr(doc, "Modified", False)),
            }
        )
    return _json(docs)


def _settings_root() -> dict:
    """The synthetic settings root: one node per registered feature."""
    features = []
    seen = set()
    for manifest in FerroCADGui.providers():
        feature = manifest["feature"]
        if feature in seen:
            continue
        seen.add(feature)
        features.append(feature)
    objects = [
        {
            "name": f"{_SETTINGS_ROOT}/{feature}",
            "label": str(feature).title(),
            "type": _SETTINGS_TYPE,
        }
        for feature in features
    ]
    return {"name": _SETTINGS_ROOT, "label": _SETTINGS_ROOT, "objects": objects}


def _settings_feature(object_name):
    """The registered feature id for a synthetic ``Settings/<Feature>`` path.

    Returns ``None`` when the path is not in the synthetic namespace. A segment
    that does not name a registered feature is returned as-is, so the caller can
    report the unknown path in the usual style (``[]`` / ``ok: false``).
    """
    prefix = _SETTINGS_ROOT + "/"
    if not isinstance(object_name, str) or not object_name.startswith(prefix):
        return None
    node = object_name[len(prefix):]
    features = []
    for manifest in FerroCADGui.providers():
        feature = manifest["feature"]
        if feature not in features:
            features.append(feature)
    if node in features:
        return node
    for feature in features:
        if str(feature).title() == node:
            return feature
    return node


def _settings_properties(feature: str) -> list:
    """The rows under ``Settings/<Feature>``: the provider selector, then settings."""
    manifests = FerroCADGui.providers(feature)
    if not manifests:
        return []
    active = FerroCADGui.activeProvider(feature)
    label = next(
        (item["label"] for item in manifests if item["backend"] == active),
        str(active or ""),
    )
    rows = [
        {
            "name": "provider",
            "label": "Provider",
            "type": "App::PropertyEnumeration",
            "value": label,
            "status": "provider",
            "editable": True,
            "kind": "enum",
            "choices": [item["label"] for item in manifests],
        }
    ]
    rows.extend(FerroCADGui.settings(feature))
    reset = _APPEARANCE_RESET_COMMANDS.get(feature)
    if reset is not None and reset in FreeCADGui.listCommands():
        # An action row, not a setting: a settings-surface button runs `command`.
        # The property pane keeps it read-only until the host renders that kind.
        rows.append(
            {
                "name": "reset",
                "label": "Reset to edition defaults",
                "type": "FerroCAD::Command",
                "value": "",
                "status": "action",
                "editable": False,
                "kind": "command",
                "command": reset,
            }
        )
    return rows


def _expression_properties(obj) -> set:
    """Names of properties that are driven by an expression (not freely settable)."""
    try:
        return {name for name, _ in obj.ExpressionEngine}
    except Exception:
        return set()


def _property_choices(obj, prop: str) -> list:
    """An enumeration's allowed values; ``[]`` for any other property."""
    try:
        return list(obj.getEnumerationsOfProperty(prop) or [])
    except Exception:
        return []


def properties(object_name: str) -> str:
    """Property rows for one object, for the property editor pane.

    ``editable`` marks a property the editor can change, and ``kind`` selects the
    control (and the coercion in :func:`set_property`). A property set by an
    expression is read-only, because a recompute would overwrite the edit.

    ``Label`` comes first even though it is not in ``PropertiesList``: FreeCAD
    shows it as an ordinary row and the editor renames through it, so the Rust
    half synthesizes it the same way and the two panes cannot differ.

    ``Settings/<Feature>`` is resolved first and needs no active document: its
    rows are the feature's provider selector followed by the active provider's
    settings schema. An unknown ``Settings/...`` path is ``[]``. Document names
    never contain ``/``, so the two namespaces cannot collide.
    """
    feature = _settings_feature(object_name)
    if feature is not None:
        return _json(_settings_properties(feature))
    doc = _active_doc()
    obj = doc.getObject(object_name)
    if obj is None:
        return _json([])
    driven = _expression_properties(obj)
    # `Label` is a document-object field, not a property-container entry, and the
    # editor shows it as the first row. `kind="text"` is what makes it editable.
    rows = [
        {
            "name": "Label",
            "type": "App::PropertyString",
            "value": str(obj.Label),
            "status": "",
            "editable": True,
            "kind": "text",
        }
    ]
    for prop in obj.PropertiesList:
        # The synthesized row above is the one the editor edits. A restored archive can
        # also carry `Label` in the property container; listing it twice would put two
        # rows in the pane.
        if prop == "Label":
            continue
        try:
            value = getattr(obj, prop)
        except Exception:
            value = "<error>"
        try:
            status = ", ".join(obj.getTypeOfProperty(prop))
        except Exception:
            status = ""
        type_id = obj.getTypeIdOfProperty(prop)
        kind = _fc.propertyKindOf(obj, prop)
        try:
            text_value = _fc.formatProperty(obj, prop)
        except Exception:
            # A property the engine does not model still shows *something*; it just
            # stays read-only, because `kind` is empty for it as well.
            text_value = str(value)
        row = {
            "name": prop,
            "type": type_id,
            "value": text_value,
            "status": status,
            "editable": False,
            "kind": kind,
        }
        if kind == "enum":
            # The select box needs the property's own options; without them the
            # row would fall back to a text field that can only mis-spell a value.
            row["choices"] = _property_choices(obj, prop)
        row["editable"] = bool(row["kind"]) and prop not in driven
        rows.append(row)
    return _json(rows)


def set_property(object_name: str, prop: str, text: str) -> str:
    """Set one property from its editor string, in a named transaction.

    Returns ``{"ok": bool, "error": str}``. The transaction makes the edit a
    single undo step; recompute then propagates it (for example to an
    expression-driven property elsewhere in the document).

    ``Settings/<Feature>`` routes here too: ``provider`` switches the active
    backend (label or backend id), anything else goes to
    :func:`FerroCADGui.setSetting`. Neither needs an active document.
    """
    feature = _settings_feature(object_name)
    if feature is not None:
        return _json(_set_setting(feature, object_name, prop, text))
    doc = _active_doc()
    obj = doc.getObject(object_name)
    if obj is None:
        return _json({"ok": False, "error": f"no object {object_name!r}"})
    if prop == "Label":
        # The row `properties()` synthesizes has to be settable, or the pane shows a
        # field that refuses every edit. A rename is its own transaction and does
        # not recompute (nothing consumes a label).
        doc.openTransaction("Rename")
        try:
            obj.Label = text
        except Exception as exc:
            doc.abortTransaction()
            return _json({"ok": False, "error": str(exc)})
        doc.commitTransaction()
        return _json({"ok": True, "error": ""})
    if prop not in obj.PropertiesList:
        return _json({"ok": False, "error": f"no property {prop!r}"})
    if prop in _expression_properties(obj):
        return _json({"ok": False, "error": f"{prop} is set by an expression"})
    try:
        value = _fc.coercePropertyText(obj, prop, text)
    except Exception as exc:
        return _json({"ok": False, "error": str(exc)})

    doc.openTransaction(f"Edit {prop}")
    try:
        setattr(obj, prop, value)
    except Exception as exc:
        doc.abortTransaction()
        return _json({"ok": False, "error": str(exc)})
    doc.commitTransaction()
    doc.recompute()
    return _json({"ok": True, "error": ""})


def _set_setting(feature: str, object_name: str, prop: str, text: str) -> dict:
    """Route one ``Settings/<Feature>`` edit; never raises into the shell."""
    manifests = FerroCADGui.providers(feature)
    if not manifests:
        return {"ok": False, "error": f"no object {object_name!r}"}
    if prop == "provider":
        backend = next(
            (
                item["backend"]
                for item in manifests
                if text in (item["label"], item["backend"])
            ),
            None,
        )
        if backend is None:
            return {
                "ok": False,
                "error": f"no provider {text!r} for feature {feature!r}",
            }
        try:
            return FerroCADGui.setActiveProvider(feature, backend)
        except Exception as exc:  # noqa: BLE001 - a bad id is not fatal here
            return {"ok": False, "error": str(exc)}
    if prop == "reset":
        result = FerroCADGui.resetAppearance(feature)
        if not result.get("ok"):
            detail = result.get("status") or "; ".join(result.get("errors") or [])
            return {"ok": False, "error": detail or "appearance reset failed"}
        return {
            "ok": True,
            "feature": feature,
            "name": "reset",
            "value": "",
            "status": result.get("status") or "",
            "view": result.get("view") or {},
            "errors": list(result.get("errors") or []),
        }
    return FerroCADGui.setSetting(feature, prop, text)


def add_namespace(name: str, value) -> None:
    """Expose ``value`` to the console under ``name``.

    Workbenches call this from their app script after ``bootstrap`` so their commands
    are reachable at the prompt (``Toy.makeSlab(...)``) without an import. The
    namespace survives console submissions; it is rebuilt only by ``bootstrap``.
    """
    _NAMESPACE[name] = value


def _dispatch_event(payload_json: str) -> str:
    """Deliver one host event to the mods subscribed through ``FerroCAD.subscribe``.

    ``payload_json`` is ``{"id": ..., "payload": {...}}``; the registry and its
    "a raising handler is reported, the subscription stays" rule live on the
    ``FerroCAD`` facade, because that is the extension surface a mod declares.
    """
    FerroCAD._dispatch_event(json.loads(payload_json))
    return _json({"ok": True})


def evaluate(code: str) -> str:
    """Evaluate one console line, capturing stdout/stderr and any traceback."""
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
        try:
            try:
                value = eval(code, _NAMESPACE)
                if value is not None:
                    print(repr(value))
            except SyntaxError:
                exec(code, _NAMESPACE)
            return _json({"ok": True, "output": buf.getvalue().rstrip("\n")})
        except Exception as exc:
            # The console is where a user reads a failure, so an engine that cannot format a
            # traceback (RustPython's frozen pylib answers "") still has to name the
            # exception instead of printing an empty line.
            detail = traceback.format_exc()
            if not detail.strip():
                detail = "%s: %s\n" % (type(exc).__name__, exc)
            buf.write(detail)
            return _json({"ok": False, "output": buf.getvalue().rstrip("\n")})


def _stage_mesh_rows(have=()):
    """The rows behind :func:`stage_meshes`, as Python objects.

    Built once: :func:`stage_meshes` serializes them for scripts and the docs
    tooling, and :func:`stage_meshes_typed` hands them to the Rust host as-is. A
    provider may pack its numeric arrays as `bytes` (the Part hook does, through
    ``Shape.mesh(binary=True)``); the host reads those through the C API, and
    :func:`_expand_packed_arrays` unpacks them for the text form.

    ``have`` names the objects the host already meshed from their `Shape`. For those
    only a module's own override is asked for (``display_mesh_override``), never the
    default tessellation of a shape the host has — which is what keeps a document
    sync from copying the same triangles through the interpreter and back.
    """
    try:
        doc = _active_doc()
    except Exception:
        return []

    objects = list(doc.Objects)
    drawable = set(doc.drawableObjects())
    covered = set(have)

    meshes = []
    for index, obj in enumerate(objects, start=1):
        if obj.Name not in drawable:
            continue
        mesh = (
            FerroCAD.display_mesh_override(obj)
            if obj.Name in covered
            else FerroCAD.display_mesh(obj)
        )
        if mesh is None:
            continue
        meshes.append({"object": obj.Name, "label": obj.Label, "entity": index, **mesh})
    return meshes


def stage_meshes() -> str:
    """The tessellated shapes the viewport draws, as JSON.

    Only objects a registered module can display are included (the mesh comes from
    ``FerroCAD.display_mesh``, so this module names no workbench), and only objects the
    **document** says are drawn: a hidden object is skipped, and so is one consumed by
    a feature's ``Base`` (the feature's shape replaces it). Those two rules live in the
    engine (``doc.drawableObjects()``), so the browser host applies exactly the same
    ones. ``entity`` is the object's 1-based position in the document, so the host can
    map a pick back to a name.

    Returns ``[]`` for an empty document as well as for an edition with no display
    provider. The host tells the two apart with :func:`display_surface`: the viewport
    falls back to its `pivy.coin` placeholder only when the edition has no provider,
    and a headless run treats an empty stage as an empty view for an edition that has
    one.

    The Rust host does **not** call this: it uses :func:`stage_meshes_typed`, which
    skips the ``json.dumps``. This form stays for scripts and the docs tooling, which
    parse text (``tools/workflows/04_toy_workbench.py``).
    """
    return _json([_expand_packed_arrays(row) for row in _stage_mesh_rows()])


# The row arrays an optimised provider may pack as `bytes` (little-endian `f32`
# triples for the point arrays, `u32` for the index arrays).
_POINT_ARRAYS = ("positions", "normals")
_INDEX_ARRAYS = (
    "triangles",
    "triangle_parts",
    "edges",
    "segment_parts",
    "vertices",
    "vertex_parts",
)


def _expand_packed_arrays(row: dict) -> dict:
    """A row with any packed arrays unpacked into lists of numbers.

    ``stage_meshes_typed`` hands the host ``bytes`` when the provider produced them
    that way, because one buffer beats a Python object per number on a large
    tessellation. ``stage_meshes`` promises the JSON shape either way, so the text
    path unpacks here.
    """
    for key in _POINT_ARRAYS:
        data = row.get(key)
        if isinstance(data, bytes):
            numbers = struct.unpack(f"<{len(data) // 4}f", data)
            row[key] = [numbers[i : i + 3] for i in range(0, len(numbers), 3)]
    for key in _INDEX_ARRAYS:
        data = row.get(key)
        if isinstance(data, bytes):
            row[key] = list(struct.unpack(f"<{len(data) // 4}I", data))
    return row


def stage_meshes_typed(have_json: str = "[]") -> list:
    """The same rows as :func:`stage_meshes`, unserialized.

    ``ferrocad_shell_python`` calls this through PyO3. Going through ``json.dumps``
    here and ``serde_json`` in Rust turned every coordinate into text and back, which
    is the cost that grows with the triangle count; the row shape is unchanged, except
    that a provider may pack its arrays as ``bytes`` for the host to read directly.

    ``have_json`` is the host's list of objects it already meshed from their `Shape`:
    those are skipped (see :func:`_stage_mesh_rows`), so a desktop host does not copy
    a million triangles through the interpreter twice.
    """
    try:
        have = json.loads(have_json) if have_json else []
    except Exception:
        have = []
    return _stage_mesh_rows(have)


def display_surface() -> str:
    """Whether this edition draws the document itself, as JSON.

    ``{"providers": <n>}``: ``n > 0`` means a workbench registered a display
    provider, so the edition owns what the viewport shows and an empty document
    is an empty view. ``n == 0`` is the geometry-free base script, where the host
    may fall back to its demo scene — that placeholder is the only thing that
    exercises the render and pick path there.

    The host asks this once, when it creates the viewport, so a slow answer is
    fine and a missing function (an older payload) reads as "no providers".
    """
    try:
        return _json({"providers": len(FerroCAD.display_providers())})
    except Exception:
        return _json({"providers": 0})


def active_document() -> str:
    """The active document's name, as JSON (``""`` when none is open).

    A ``--script`` run may create or switch documents after the edition's
    bootstrap, so the host asks for the active one instead of assuming the
    document the bootstrap made.
    """
    try:
        return _json({"document": _active_doc().Name})
    except Exception:
        return _json({"document": ""})


def interaction(
    object_name: str,
    manipulator: str,
    action: str,
    element: str,
    values_json: str,
    host_json: str = "",
) -> str:
    """Apply a manipulator commit through the module that supports it.

    The manipulator is presentation-side (`ferrocad_stage::Manipulator`); the edit it
    implies belongs to the workbench (``FerroCAD.register_interaction_provider``). This
    function only resolves the object and marshals the request; the shell names no
    workbench and links no kernel. Returns ``{"ok": ...}``, or ``null`` when no provider
    owns the commit — which leaves the document half's own implementation to run.

    An **empty** ``object_name`` marks a *creating* commit (a tool that finished a
    shape): there is no object to resolve yet, so the provider receives ``None`` and
    creates it.

    ``host_json`` names the body a creating tool anchored on (``{"object": "Box",
    "element": "Face6"}``), or is empty when the tool started on the workplane. The
    provider receives the resolved document object, so a drawing tool can imprint its
    profile into the face instead of adding an object.
    """
    try:
        doc = _active_doc()
    except Exception as exc:
        return _json({"ok": False, "error": str(exc)})
    # A *creating* commit (a tool finishing a shape) has no object yet: the workbench
    # makes it, and the Rust host passes an empty name for exactly that case.
    base = None
    if object_name:
        base = doc.getObject(object_name)
        if base is None:
            return _json({"ok": False, "error": f"no object named {object_name}"})
    try:
        values = [float(value) for value in json.loads(values_json)]
    except Exception as exc:
        return _json({"ok": False, "error": f"bad values: {exc}"})
    host = None
    if host_json:
        try:
            named = json.loads(host_json)
        except Exception as exc:
            return _json({"ok": False, "error": f"bad host: {exc}"})
        host_name = (named or {}).get("object") or ""
        if host_name:
            host_object = doc.getObject(host_name)
            if host_object is None:
                return _json({"ok": False, "error": f"no object named {host_name}"})
            host = {"object": host_object, "element": named.get("element") or ""}

    result = FerroCAD.interaction(base, manipulator, action, element, values, host)
    if result is None:
        # No provider owns this `(manipulator, action)`. ``null`` says exactly that: the
        # document half's own implementation is what should run (the generic transform
        # gizmo in a build with no edition mod).
        return _json(None)
    return _json(result)


def manipulator_specs(payload_json: str) -> str:
    """The handles the mods declare for the shell's current selection, as JSON.

    ``payload_json`` is ``{"object": "Slab", "element": "Face3"}``. A missing key
    means no object and no element. The answer is ``{"specs": [...]}`` with the
    declarations in provider order.

    The selection arrives as a name; a provider receives the **document object** it
    names, the same way :func:`manipulator_probe` and the ``interaction`` half do. A
    provider cannot act on a string, so a name with no live object is passed as
    ``None``.

    The selection path must not break because of a mod: a provider that raises is
    reported and skipped by ``FerroCAD.manipulator_specs``, and a spec that does
    not serialise is reported here and dropped while its siblings survive.
    """
    try:
        payload = json.loads(payload_json)
    except Exception:
        payload = {}
    if not isinstance(payload, dict):
        payload = {}

    object_name = payload.get("object")
    element = payload.get("element")

    base = None
    if object_name:
        try:
            base = _active_doc().getObject(object_name)
        except Exception:  # noqa: BLE001 - no document is not a failure here
            base = None

    try:
        specs = FerroCAD.manipulator_specs(base, element)
    except Exception as exc:  # noqa: BLE001 - selection must never fail here
        print(
            "ferrocad_shell: manipulator specs failed: %s" % exc,
            file=sys.stderr,
        )
        specs = []

    serialisable = []
    for spec in specs:
        try:
            json.dumps(spec)
        except (TypeError, ValueError) as exc:
            print(
                "ferrocad_shell: dropping a non-serialisable manipulator spec: %s"
                % exc,
                file=sys.stderr,
            )
            continue
        serialisable.append(spec)
    return _json({"specs": serialisable})


def manipulator_probe(payload_json: str) -> str:
    """What a workbench's kernel knows about one manipulator on one element, as JSON.

    ``payload_json`` is ``{"object": "Box", "element": "Edge1", "manipulator":
    "dress_up"}``. The answer is ``null`` when no module owns the question, otherwise
    ``{"values": [number], "min": number|null, "max": number|null, "note": str}``,
    plus ``"mode"`` (``"fillet"``/``"chamfer"``) when a dress-up seed carries a kind.

    ``values`` is the operation the selection already carries — an existing extrusion's
    signed length, an existing fillet's radius, or a chamfer's **two** distances — so the
    handle opens where the feature currently is. The stage derives a conservative range on
    its own; ``min``/``max`` are the kernel's sharper answer. ``null`` is an answer ("no
    opinion"), not an error.
    """
    try:
        payload = json.loads(payload_json)
    except Exception:
        payload = {}
    if not isinstance(payload, dict):
        payload = {}

    object_name = payload.get("object") or ""
    element = payload.get("element") or ""
    manipulator = payload.get("manipulator") or ""
    if not object_name or not manipulator:
        return _json(None)

    try:
        doc = _active_doc()
    except Exception:
        return _json(None)
    base = doc.getObject(object_name)
    if base is None:
        return _json(None)

    # A provider that raises is a bug in the module, not in the question: the host
    # reports it through its own console path rather than silently narrowing a range.
    result = FerroCAD.manipulator_probe(base, element, manipulator)
    return _json(result)


def commands() -> str:
    """The registered workbench commands, with resources and live state, as JSON.

    A command is `FreeCADGui`-registered by the workbench (see
    ``docs/developer/workbenches/actions-and-tools.md``); this script only marshals the list, so the
    shell names no workbench either.

    FerroCAD extends ``GetResources()`` with optional keys the upstream facade does
    not know about: ``FerroCAD_Surface`` (which chrome surface owns the command —
    ``dock``, ``creation``, ``radial``, ``palette``, ``hidden`` or a header control),
    ``FerroCAD_Category`` (the creation pill's tier for a ``creation`` tool),
    ``FerroCAD_Target`` (the context kinds a ``radial`` verb applies to),
    ``FerroCAD_WheelGroup`` (the wheel category a ``radial`` verb is a child of),
    ``FerroCAD_Parent`` (the surface's primary command id, for a row in that control's
    popover) and ``FerroCAD_Short`` (a compact popover label, used when the full one
    repeats the control's name). They are added here, in the shell bridge, so
    ``FreeCADGui`` itself stays upstream-shaped; the JSON keeps the neutral field names
    ``surface``/``category``/``target``/``wheel_group``/``parent``/``short``. A
    ``checkable`` flag is
    forwarded too, because it changes row behaviour (a toggle keeps its popover open);
    it is true when the command declares ``Checkable`` or implements ``IsChecked``.
    """
    entries = FreeCADGui._command_list()
    registry = getattr(FreeCADGui, "_COMMANDS", {})
    read_resources = getattr(FreeCADGui, "_resources", None)
    for entry in entries:
        command = registry.get(entry["id"])
        resources = read_resources(command) if command is not None and read_resources else {}
        entry["surface"] = str(resources.get("FerroCAD_Surface") or "")
        entry["parent"] = str(resources.get("FerroCAD_Parent") or "")
        entry["short"] = str(resources.get("FerroCAD_Short") or "")
        entry["tone"] = str(resources.get("FerroCAD_Tone") or "")
        # The creation pill's category (`Sketch`, `Solid`, …) and the context kinds a
        # wheel verb applies to (`body`, `face`, `edge`). Both are optional: a
        # command that names neither is a plain creation entry or an any-context verb.
        entry["category"] = str(resources.get("FerroCAD_Category") or "")
        entry["target"] = str(resources.get("FerroCAD_Target") or "")
        entry["gate"] = str(resources.get("FerroCAD_Gate") or "")
        # The wheel category a radial verb is a child of (`Workplane`, `Booleans`, …).
        # A group is one wedge that opens its verbs, so the root ring stays readable.
        entry["wheel_group"] = str(resources.get("FerroCAD_WheelGroup") or "")
        # Upstream's icon resource. The shell resolves it as a vendored icon key
        # first, so a mod can name a glyph directly, then as a curated command id.
        entry["pixmap"] = str(resources.get("Pixmap") or "")
        # Also offer this command in the radial menu, beside the object verbs.
        entry["wheel"] = bool(resources.get("FerroCAD_Wheel"))
        # A command that reports checked state is a toggle even when it predates the
        # `Checkable` key (upstream workbenches define `IsChecked`, not the resource).
        entry["checkable"] = bool(resources.get("Checkable")) or callable(
            getattr(command, "IsChecked", None)
        )
    return _json(entries)


def run_command(name: str) -> str:
    """Invoke a workbench command by id; returns ``{ok, status?, dialog?, token?}``."""
    return _json(FreeCADGui._run(name))


# ---------------------------------------------------------------------------
# Workbenches
# ---------------------------------------------------------------------------


def workbenches() -> str:
    """Every registered workbench and what it declares, as JSON.

    ``{"active": name-or-"", "workbenches": [{name, menu, tooltip, icon, initialized,
    toolbars: [{name, commands}], menus: [{path, commands}], context: [...]}]}``.
    A workbench that has not been activated yet has ``initialized: false`` and empty
    tables: ``Initialize`` is where it registers its commands and appends its rows.
    """
    return _json(FreeCADGui._workbench_catalogue())


def activate_workbench(payload_json: str) -> str:
    """Activate a workbench by name and return the catalogue.

    ``payload_json`` is ``{"name": "SimpleCADWorkbench"}``. Activation runs the
    workbench's ``Initialize`` once — that is what registers its commands and appends
    its toolbars and menus — and the Qt half (``Activated``) only where the host has
    adopted a real Qt main window. The answer is the whole catalogue with ``ok``, so a
    caller can check ``active`` and read the declarations in one call.
    """
    try:
        payload = json.loads(payload_json or "{}")
    except Exception:
        payload = {}
    if not isinstance(payload, dict):
        payload = {}
    name = payload.get("name") or ""
    try:
        FreeCADGui.activateWorkbench(name)
    except Exception as exc:  # noqa: BLE001 - report, do not raise into the shell
        return _json({"ok": False, "error": str(exc)})
    answer = FreeCADGui._workbench_catalogue()
    answer["ok"] = True
    return _json(answer)


# ---------------------------------------------------------------------------
# Python-backed interactive tools (the viewport bridge)
# ---------------------------------------------------------------------------

#: The id prefix a command uses to request a Python-backed tool session.
#: The Rust shell strips it and asks :func:`tool_bridge` for the named bridge.
PYTHON_TOOL_PREFIX = "python:"

#: The bridge name serving the Draft point session.
DRAFT_TOOL = "draft"

#: ``bridge verb -> FreeCADGui.draft method``. ``cancel`` is Escape and
#: ``finish`` is Enter; both are idempotent, so the shell may call them on the
#: way to ending a session that already ended itself.
_TOOL_VERBS = {
    "cancel": "escape",
    "escape": "escape",
    "finish": "finish",
    "enter": "finish",
}

#: One bridge instance per name, so the viewport and a direct caller share the
#: same Python object (the bridge itself carries no state).
_TOOL_BRIDGES: dict = {}


def tool_bridge(name: str):
    """The ``ferrocad_stage.Tool`` that forwards viewport input to ``name``.

    The shell wraps this in a native tool and installs it on the viewport. A left
    click on the viewport arrives as a ``PointerEvent`` whose ``snap`` is the
    point the viewport already resolved; the bridge hands that point to
    ``FreeCADGui.draft.pick``. ``status`` reports the live Draft session (label,
    placed point count and hint) for the shell's tool strip, and ``cancel``
    ends it through ``draft.escape``.

    Raises ``KeyError`` for an unknown name; the shell reports that as "no such
    tool".
    """
    name = str(name)
    if name != DRAFT_TOOL:
        raise KeyError(f"no Python tool bridge {name!r}")
    bridge = _TOOL_BRIDGES.get(name)
    if bridge is None:
        bridge = _make_draft_bridge()
        _TOOL_BRIDGES[name] = bridge
    return bridge


def tool_command(name: str, verb: str) -> bool:
    """Send a session verb (``cancel``/``finish``) to a Python-backed tool.

    Returns whether the bridge existed and its action ran. This is the key path:
    ``Esc`` maps to ``draft.escape`` and ``Enter`` to ``draft.finish``.
    """
    if str(name) != DRAFT_TOOL:
        return False
    draft = getattr(FreeCADGui, "draft", None)
    action = getattr(draft, _TOOL_VERBS.get(str(verb), str(verb)), None)
    if not callable(action):
        return False
    try:
        action()
    except Exception:  # noqa: BLE001 - one broken session is not fatal
        traceback.print_exc()
        return False
    return True


def _make_draft_bridge():
    """Build the Draft bridge (lazily: the stage extension is optional)."""
    import ferrocad_stage as stage

    class DraftTool(stage.Tool):
        """Forward a viewport click to the live Draft point session."""

        def on_event(self, event):
            if event.kind != stage.PointerKind.Down:
                return False
            if event.button != stage.MouseButton.Left:
                return False
            # The viewport resolves the world point (a feature snap, the picked
            # surface point or the grid node); fall back to the raw hit as the
            # headless tests and a snap-less viewport provide it.
            point = event.snap
            if point is None:
                point = event.world()
            if point is None:
                return False
            draft = getattr(FreeCADGui, "draft", None)
            pick = getattr(draft, "pick", None)
            if not callable(pick):
                return False
            pick(tuple(point))
            return True

        def status(self):
            snapper = getattr(FreeCADGui, "Snapper", None)
            source = getattr(
                getattr(FreeCADGui, "draftToolBar", None), "sourceCmd", None
            )
            running = bool(getattr(snapper, "running", False))
            return {
                "id": DRAFT_TOOL,
                "label": getattr(source, "feature_name", None) or "Draft",
                "active": bool(running and source is not None),
                "points": len(getattr(source, "node", ()) or ()),
                "hint": getattr(source, "last_hint", "") or "",
            }

        def cancel(self):
            return tool_command(DRAFT_TOOL, "cancel")

    return DraftTool()


def dialog_accept(payload_json: str) -> str:
    """Accept an open dialog: ``{"token": ..., "values": {...}}``.

    The shell has already validated and typed the values; this hands them to the
    command's ``on_accept`` (which owns its transaction) and returns its result.
    """
    payload = json.loads(payload_json)
    return _json(
        FreeCADGui._accept(payload["token"], payload.get("values") or {})
    )


def dialog_cancel(token: str) -> str:
    """Cancel an open dialog and drop its token."""
    return _json(FreeCADGui._cancel(token))


def set_selection(pairs_json: str) -> str:
    """Replace ``FreeCADGui.Selection`` with the shell's selection.

    The payload is ``[{"object": name, "elements": [...]}, ...]``; the facade
    snapshot takes ``(name, elements)`` pairs, so the two are translated here. The
    shell owns the selection; this push is what makes it visible to a command's
    ``IsActive`` and ``Activated`` (see ``docs/developer/workbenches/actions-and-tools.md`` §5).
    """
    items = json.loads(pairs_json)
    FreeCADGui.Selection._set(
        [(item["object"], item.get("elements") or []) for item in items]
    )
    return _json({"ok": True})


def _point_triples(points) -> list:
    """World points as JSON `[x, y, z]` triples.

    The facade keeps the caller's own vector type (a ``FreeCAD.Vector`` from a
    workbench, or whatever a test supplied), which ``json.dumps`` cannot serialise.
    The shell's record carries plain numbers, so the conversion happens here.
    """
    triples = []
    for point in points or ():
        values = point.getValue() if callable(getattr(point, "getValue", None)) else point
        if not isinstance(values, (tuple, list)) or len(values) != 3:
            values = (values.x, values.y, values.z)
        triples.append([float(values[0]), float(values[1]), float(values[2])])
    return triples


def take_selection_requests() -> str:
    """Drain the writes a script queued on ``FreeCADGui.Selection``.

    The shell owns the selection; ``Selection.addSelection``/``removeSelection``/
    ``clearSelection``/``setPreselection`` update the facade's snapshot **and** queue
    the operation, because Python cannot command the viewport synchronously. This is
    the other half of the bridge: the payload is a JSON list of
    ``{"op", "object", "elements", "points"}`` records, in the order they were
    requested, and the queue is empty afterwards. ``points`` are ``[x, y, z]``
    triples, not the caller's vector objects.

    Every record is applied by the shell to its own selection, so a script
    (SimpleCAD's controller, a macro) selects exactly what a click would. A
    ``preselect`` record names the object under the pointer; the viewport owns hover,
    so the shell keeps it as session state rather than re-selecting.
    """
    requests = FreeCADGui.Selection._take_requests()
    return _json(
        [
            {
                "op": request.get("op", ""),
                "object": request.get("object", ""),
                "elements": [str(name) for name in request.get("elements") or ()],
                "points": _point_triples(request.get("points")),
            }
            for request in requests
        ]
    )


def _seed_setting(payload_json: str) -> str:
    """Seed one host-store value into ``FreeCAD.ParamGet``.

    The browser's parameter store is memory-only, so a settings file imported into
    the host store would otherwise be invisible to ``FerroCAD.Grid``/``Axis`` and
    the provider registry. ``payload`` is ``{"group", "name", "value"}`` with the
    value in the store's typed form (``{"Bool": true}``, ``{"Float": 1.0}``, …).
    """
    payload = json.loads(payload_json)
    group = str(payload.get("group", ""))
    name = str(payload.get("name", ""))
    value = payload.get("value")
    if not group or not name or not isinstance(value, dict) or len(value) != 1:
        raise ValueError("a setting seed wants group, name and one typed value")
    kind, inner = next(iter(value.items()))
    parameter = FreeCAD.ParamGet("User parameter:BaseApp/Preferences/" + group)
    if kind == "Bool":
        parameter.SetBool(name, bool(inner))
    elif kind == "Int":
        parameter.SetInt(name, int(inner))
    elif kind == "Float":
        parameter.SetFloat(name, float(inner))
    elif kind == "String":
        parameter.SetString(name, str(inner))
    else:
        raise ValueError("unknown setting kind %r" % (kind,))
    return "{}"


def set_view_state(state_json: str) -> str:
    """Mirror the shell's presentation state to ``FerroCADGui.ViewState``.

    A checkable command reads it in ``IsChecked``; the shell pushes it before it
    re-lists the commands, so a ``{"view": …}`` request closes the loop.
    """
    state = json.loads(state_json)
    FerroCADGui.ViewState.grid = bool(state.get("grid", False))
    FerroCADGui.ViewState.axis_cross = bool(state.get("axis_cross", True))
    FerroCADGui.ViewState.projection = str(state.get("projection", "persp"))
    FerroCADGui.ViewState.grid_minor = float(state.get("grid_minor", 10.0))
    FerroCADGui.ViewState.grid_major = float(state.get("grid_major", 100.0))
    FerroCADGui.ViewState.grid_adaptive = bool(state.get("grid_adaptive", True))
    FerroCADGui.ViewState.grid_minor_style = str(state.get("grid_minor_style", "dots"))
    FerroCADGui.ViewState.grid_major_width = float(state.get("grid_major_width", 1.0))
    FerroCADGui.ViewState.grid_minor_width = float(state.get("grid_minor_width", 1.0))
    radius = state.get("grid_radius")
    FerroCADGui.ViewState.grid_radius = None if radius is None else float(radius)
    return _json({"ok": True})


def appearance_view() -> str:
    """The appearance policy the shell should apply at boot, as JSON.

    This is the Python half of the boot hook: it installs the edition's declared
    presets under the user's persisted values and then asks
    ``FerroCAD.Gizmo``/``Axis``/``Grid`` for their current policy. The reply is a
    command outcome — ``ok``, ``error``, ``status`` and ``view`` — so a host can
    decode it with the same ``CommandOutcome`` type it uses for a command; the
    ``view`` is then applied exactly as a command's. ``errors`` repeats any
    per-capability problem. A host applies it after the workbenches load and
    before the first frame's state is final.
    """
    result = FerroCADGui.appearanceView()
    errors = [str(error) for error in result.get("errors") or []]
    return _json(
        {
            "ok": not errors,
            "error": "; ".join(errors),
            "status": "",
            "view": dict(result.get("view") or {}),
            "errors": errors,
        }
    )


# ---------------------------------------------------------------------------
# Built-in commands (A2)
#
# These are app-level, not workbench-level: they act on any document object and
# every edition gets them because every edition imports this module. They follow
# the same contract as a workbench command, and each owns its transaction.
#
# Their *metadata* is not written here: it comes from the one table in
# `ferrocad_shell_api::catalog`, generated into `catalog.json` beside this module.
# Python owns only behaviour, so a label cannot be spelled one way here and
# another in the browser host.
# ---------------------------------------------------------------------------


def _load_catalog(path: pathlib.Path) -> dict:
    """Read the generated built-in catalogue."""
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


#: The built-in command table, generated by
#: `cargo run -p ferrocad_shell_api --example catalog`.
_CATALOG = _load_catalog(pathlib.Path(__file__).with_name("catalog.json"))

#: The catalogue's commands by id.
_CATALOG_COMMANDS = {entry["id"]: entry for entry in _CATALOG["commands"]}


#: ``(catalogue field, GetResources key)`` for the keys that are optional.
_CATALOG_RESOURCES = (
    ("accel", "Accel"),
    ("surface", "FerroCAD_Surface"),
    ("short", "FerroCAD_Short"),
    ("tone", "FerroCAD_Tone"),
    ("category", "FerroCAD_Category"),
    ("target", "FerroCAD_Target"),
    ("gate", "FerroCAD_Gate"),
    ("wheel_group", "FerroCAD_WheelGroup"),
    ("parent", "FerroCAD_Parent"),
)


def _catalog_resources(command_id: str) -> dict:
    """A built-in's ``GetResources()``, read from the generated catalogue.

    The four keys upstream always sees are filled unconditionally; the optional
    ones only when the table sets them. ``Checkable`` and the wheel flag are
    booleans, and a missing id is a bug in this module (the drift test reports
    it), not user input.
    """
    entry = _CATALOG_COMMANDS[command_id]
    resources = {
        "MenuText": entry["menu"],
        "ToolTip": entry["tooltip"],
        "Group": entry["group"],
        "CmdType": entry["cmd_type"],
    }
    for field, resource in _CATALOG_RESOURCES:
        value = entry.get(field)
        if value:
            resources[resource] = value
    if entry.get("wheel"):
        resources["FerroCAD_Wheel"] = True
    if entry.get("checkable"):
        resources["Checkable"] = True
    if entry.get("dev_only"):
        resources["FerroCAD_DevOnly"] = True
    return resources


def _selection() -> list:
    """The selected document objects (empty when nothing resolves)."""
    return list(FreeCADGui.Selection.getSelection())


class _DeleteCommand:
    """``App_Delete`` — remove the selected objects, or the selected sub-elements.

    Two deletes share this verb. A selection of **whole objects** (``Select: Body``) is
    the shell's own: one transaction, ``removeObject`` per object. A selection that
    names a sub-element (``Face6``, ``Edge3``) is a *shape* edit — the face or edge goes
    and the body heals — which only a workbench with a kernel can do, so it is offered
    to the registered delete providers first and falls back to the object delete when
    none claims it. The fallback is what keeps a kernel-free build (the toy edition)
    working unchanged.
    """

    def GetResources(self):
        return {
            "MenuText": "Delete",
            "ToolTip": "Delete the selected objects, or the selected faces and edges",
            "Accel": "Del",
            "Group": "Edit",
            "CmdType": "ForEdit",
            "FerroCAD_Surface": "radial",
            "FerroCAD_Tone": "destructive",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_selection())

    def Activated(self):
        doc = FreeCAD.ActiveDocument
        objects = _selection()
        if not objects:
            return {"status": "nothing selected"}
        items = [
            (item.Object, tuple(item.SubElementNames or ()))
            for item in FreeCADGui.Selection.getSelectionEx()
            if getattr(item, "Object", None) is not None
            and item.Object.Document is doc
        ]
        if any(elements for _, elements in items):
            return FerroCAD.delete_selection(items, lambda: _delete_objects(doc, objects))
        return _delete_objects(doc, objects)


def _delete_objects(doc, objects):
    """Remove whole objects as one undo step (``App_Delete``'s original body)."""
    # The label is read before the delete: an object is a live view of the document,
    # so it no longer answers once `removeObject` has run.
    labels = [obj.Label or obj.Name for obj in objects]
    doc.openTransaction("Delete")
    try:
        for obj in objects:
            doc.removeObject(obj.Name)
        doc.recompute()
        doc.commitTransaction()
    except Exception as exc:  # noqa: BLE001 - one transaction, then report
        doc.abortTransaction()
        return {"status": f"delete failed: {exc}"}
    if len(objects) == 1:
        return {"status": f"deleted {labels[0]}"}
    return {"status": f"deleted {len(objects)} objects"}


class _MoveCommand:
    """``App_Move`` — translate the selection by ``(dx, dy, dz)``.

    The non-interactive twin of the gizmo. With explicit arguments it applies them
    and returns a status; with none it returns a **floating** dialog the shell hosts.
    The dialog asks to be anchored beside the gizmo, previews the typed delta live on
    the selected shapes, and leaves the canvas interactive, so typing and dragging an
    arrow describe the same move instead of masking the model. The callback owns the
    transaction.
    """

    def GetResources(self):
        return _catalog_resources("App_Move")

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_selection())

    def Activated(self, dx=None, dy=None, dz=None):
        if dx is not None or dy is not None or dz is not None:
            result = _move_selection(float(dx or 0.0), float(dy or 0.0), float(dz or 0.0))
            result.setdefault("gizmo", _CATALOG["dialogs"]["App_Move"]["gizmo"])
            return result
        # The form is the catalogue's too: the browser's HUD and this one are one
        # spec, so the Δ fields, their labels and the gizmo directive cannot drift.
        dialog = _CATALOG["dialogs"]["App_Move"]
        return {
            **{
                key: dialog[key]
                for key in ("title", "accept", "presentation", "preview", "gizmo")
                if key in dialog
            },
            "fields": [dict(field) for field in dialog.get("fields", ())],
            # The deferred HUD's Δ fields and the visible handles must agree: Move
            # forces the translate arrows even when the session was left in rotate.
            "on_accept": lambda values: _move_selection(
                float(values.get("dx", 0.0)),
                float(values.get("dy", 0.0)),
                float(values.get("dz", 0.0)),
            ),
        }


class _RotateCommand:
    """``App_Rotate`` — put the transform gizmo in its rotation mode.

    The rings on the triad are the interaction; this is the discoverable verb that
    makes them the active handles (the radial menu is where object verbs live). A
    ring drag commits the same ``transform`` interaction a Move drag does, so the
    rotation is one undoable placement edit.

    Unlike Move there is no form: an angle is spatial (you see the ring and the
    ghost), and the host's readout already shows ``ΔθZ +15.0°`` while dragging.
    """

    def GetResources(self):
        return _catalog_resources("App_Rotate")

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_selection())

    def Activated(self):
        return {
            "status": "rotate: drag a ring (Ctrl for continuous)",
            "gizmo": "rotate",
        }


def _move_selection(dx, dy, dz):
    """Translate the current selection as one transaction."""
    doc = FreeCAD.ActiveDocument
    objects = _selection()
    if not objects:
        return {"status": "nothing selected"}
    delta = FreeCAD.Placement(FreeCAD.Vector(dx, dy, dz))
    doc.openTransaction("Move")
    try:
        for obj in objects:
            obj.Placement = delta * obj.Placement
        doc.recompute()
        doc.commitTransaction()
    except Exception as exc:  # noqa: BLE001 - one transaction, then report
        doc.abortTransaction()
        return {"status": f"move failed: {exc}"}
    if len(objects) == 1:
        return {"status": f"moved {objects[0].Label or objects[0].Name}"}
    return {"status": f"moved {len(objects)} objects"}


def _visibility_of(obj) -> bool:
    """Whether ``obj`` is drawn, from the document switch (or the view object).

    The host's hide writes a document ``Visibility`` property on first use — that is
    what puts it in the undo history — while an object that was never hidden only has
    its view object's flag.
    """
    try:
        if "Visibility" in obj.PropertiesList:
            return bool(obj.Visibility)
        return bool(obj.ViewObject.Visibility)
    except Exception:  # noqa: BLE001 - an object without a view is still drawn
        return True


def _set_visibility_of(obj, visible: bool) -> None:
    """Write the document visibility switch; the caller owns the transaction."""
    if "Visibility" not in obj.PropertiesList:
        obj.addProperty(
            "App::PropertyBool", "Visibility", "Base", "Whether the object is shown"
        )
    obj.Visibility = bool(visible)


def set_visibility(payload_json: str) -> str:
    """Toggle or set one object's visibility: the host bridge's verb.

    ``payload`` is ``{"object": str, "visible": bool|null}``, where ``null`` toggles.
    One transaction named ``Toggle visibility``, like the Rust half, so the eye icon
    and a scripted hide are the same undo step. Returns ``{ok, visible, error}``, the
    shape ``AppBackend::set_visibility`` expects.
    """
    payload = json.loads(payload_json)
    name = payload["object"]
    want = payload.get("visible")
    try:
        doc = _active_doc()
    except Exception as exc:  # noqa: BLE001 - no document is a refusal, not a crash
        return _json({"ok": False, "visible": False, "error": str(exc)})
    obj = doc.getObject(name)
    if obj is None:
        return _json({"ok": False, "visible": False, "error": f"no object {name}"})
    doc.openTransaction("Toggle visibility")
    try:
        next_visible = (not _visibility_of(obj)) if want is None else bool(want)
        _set_visibility_of(obj, next_visible)
        doc.commitTransaction()
        doc.recompute()
    except Exception as exc:  # noqa: BLE001 - one transaction, then report
        doc.abortTransaction()
        return _json({"ok": False, "visible": False, "error": str(exc)})
    return _json({"ok": True, "visible": next_visible})


class _UndoCommand:
    """``App_Undo`` — undo the document's last transaction.

    The history is the document's, not the shell's: a workbench's transaction and a
    property-pane edit land in the same stack, so one verb undoes either.
    """

    def GetResources(self):
        return _catalog_resources("App_Undo")

    def IsActive(self):
        doc = FreeCAD.ActiveDocument
        return doc is not None and doc.UndoCount > 0

    def Activated(self):
        doc = FreeCAD.ActiveDocument
        if doc is None:
            return {"ok": False, "error": "no active document"}
        names = doc.UndoNames
        if not doc.undo():
            return {"ok": False, "error": "nothing to undo"}
        doc.recompute()
        return {"ok": True, "status": f"undo: {names[0]}" if names else "undo"}


class _RedoCommand:
    """``App_Redo`` — redo the last undone transaction."""

    def GetResources(self):
        return _catalog_resources("App_Redo")

    def IsActive(self):
        doc = FreeCAD.ActiveDocument
        return doc is not None and doc.RedoCount > 0

    def Activated(self):
        doc = FreeCAD.ActiveDocument
        if doc is None:
            return {"ok": False, "error": "no active document"}
        names = doc.RedoNames
        if not doc.redo():
            return {"ok": False, "error": "nothing to redo"}
        doc.recompute()
        return {"ok": True, "status": f"redo: {names[0]}" if names else "redo"}


class _FitCommand:
    """``App_Fit`` — frame the document: a view request, not an edit."""

    def GetResources(self):
        return _catalog_resources("App_Fit")

    def Activated(self):
        return {"view": {"fit": True}}


class _ToggleVisibilityCommand:
    """``App_ToggleVisibility`` — hide the selection, or show it if all is hidden.

    One verb for the whole selection: if anything is still visible, hide them all;
    otherwise show them all. One transaction, so one undo step.
    """

    def GetResources(self):
        return _catalog_resources("App_ToggleVisibility")

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_selection())

    def Activated(self):
        doc = FreeCAD.ActiveDocument
        objects = _selection()
        if doc is None or not objects:
            return {"ok": False, "error": "nothing selected"}
        target = not any(_visibility_of(obj) for obj in objects)
        doc.openTransaction("Toggle visibility")
        try:
            for obj in objects:
                _set_visibility_of(obj, target)
            doc.recompute()
            doc.commitTransaction()
        except Exception as exc:  # noqa: BLE001 - one transaction, then report
            doc.abortTransaction()
            return {"ok": False, "error": str(exc)}
        verb = "showed" if target else "hid"
        if len(objects) == 1:
            return {"ok": True, "status": f"{verb} {objects[0].Label or objects[0].Name}"}
        return {"ok": True, "status": f"{verb} {len(objects)} objects"}


FreeCADGui.addCommand("App_Delete", _DeleteCommand())
# The wheel verbs register here rather than with the other built-ins below:
# the radial menu sorts by tone *stably*, so registration order is its compass
# order, and ``Move`` has to stay north of ``Set WP``. ``Hide/Show`` is radial too
# but registered with the rest: the palette lists matches in registry order, so it
# must not land in front of the ``App_Toggle*`` header commands.
FreeCADGui.addCommand("App_Move", _MoveCommand())
FreeCADGui.addCommand("App_Rotate", _RotateCommand())


#: The provider feature whose backend may own the drawn grid. The shell names
#: the feature it controls, never a backend: which provider draws (and how) is
#: the registry's answer.
_GRID_FEATURE = "grid"

#: The provider feature whose backend may own the drawn axis cross. Like the
#: grid, the shell names the feature it controls and the registry names the
#: backend that draws it.
_AXIS_FEATURE = "axis"

#: The one grid-settings surface the grid commands select (S4).
_GRID_SETTINGS_NODE = "Settings/Grid"

#: The one axis-settings surface the axis settings command selects.
_AXIS_SETTINGS_NODE = "Settings/Axis"

#: The reset command a feature's settings surface offers, when it has one. The
#: row's ``command`` field is what a button hook runs; a generic text edit of
#: ``reset`` goes through the same Python surface in :func:`_set_setting`.
_APPEARANCE_RESET_COMMANDS = {
    "gizmo": "App_ResetGizmoAppearance",
    "axis": "App_ResetAxisAppearance",
    "grid": "App_ResetGridAppearance",
}


def grid_summary() -> str:
    """The grid's provider and spacing for the shell's popover.

    ``backend``/``label`` name the active provider and ``spacing`` is its
    ``minor`` row's display value (``"10 mm"``); ``providers`` lists every
    registered grid backend with its ``active`` flag. The shape is closed: when
    no grid provider is registered, the same keys are present with ``None`` and
    an empty list, so the popover never has to special-case the empty state.
    """
    manifests = FerroCADGui.providers(_GRID_FEATURE)
    providers = [
        {
            "backend": manifest["backend"],
            "label": manifest["label"],
            "active": bool(manifest["active"]),
        }
        for manifest in manifests
    ]
    if not manifests:
        return _json(
            {
                "feature": _GRID_FEATURE,
                "backend": None,
                "label": None,
                "spacing": None,
                "providers": [],
            }
        )

    active = next(
        (manifest for manifest in manifests if manifest["active"]), manifests[0]
    )
    rows = {row["name"]: row for row in FerroCADGui.settings(_GRID_FEATURE)}
    spacing = None
    for name in ("spacing", "minor"):
        row = rows.get(name)
        if row is not None:
            spacing = row["value"]
            break
    if spacing is None:
        # A backend that advertises no spacing row still draws the one world
        # grid, whose step FerroCAD.Grid owns.
        spacing = "%g mm" % FerroCAD.Grid.spacing

    return _json(
        {
            "feature": _GRID_FEATURE,
            "backend": active["backend"],
            "label": active["label"],
            "spacing": spacing,
            "providers": providers,
        }
    )


def _grid_view_request():
    """The ``{"view": …}`` request for the current grid settings.

    The composition is Gui policy: ``FerroCAD.Grid.apply()`` describes the native
    ground and the active provider's ``grid_overlay`` claim says whether it draws
    the grid itself. Both live in :func:`FerroCADGui.gridViewRequest`; this
    bridge only forwards it, so a command and the shell cannot derive different
    claims.
    """
    return FerroCADGui.gridViewRequest()


def axis_summary() -> str:
    """The axis's provider and stem size for the shell's popover.

    ``backend``/``label`` name the active provider and ``length``/``width`` are
    its rows' display values with the ``px`` unit the schema leaves implicit
    (``"80.0 px"``); ``providers`` lists every registered axis backend with its
    ``active`` flag. The shape is closed: when no axis provider is registered,
    the same keys are present with ``None`` and an empty list.
    """
    manifests = FerroCADGui.providers(_AXIS_FEATURE)
    providers = [
        {
            "backend": manifest["backend"],
            "label": manifest["label"],
            "active": bool(manifest["active"]),
        }
        for manifest in manifests
    ]
    if not manifests:
        return _json(
            {
                "feature": _AXIS_FEATURE,
                "backend": None,
                "label": None,
                "length": None,
                "width": None,
                "providers": [],
            }
        )

    active = next(
        (manifest for manifest in manifests if manifest["active"]), manifests[0]
    )
    rows = {row["name"]: row for row in FerroCADGui.settings(_AXIS_FEATURE)}
    size = {}
    for name in ("length", "width"):
        row = rows.get(name)
        if row is not None:
            # The schema publishes the stems as bare floats; the label carries
            # the ``px`` unit, so the summary spells it out.
            size[name] = "%s px" % row["value"]
        else:
            # A backend that advertises no stem row still draws the one world
            # axis, whose size FerroCAD.Axis owns.
            size[name] = "%g px" % getattr(FerroCAD.Axis, name)

    return _json(
        {
            "feature": _AXIS_FEATURE,
            "backend": active["backend"],
            "label": active["label"],
            "length": size["length"],
            "width": size["width"],
            "providers": providers,
        }
    )


def provider_features() -> str:
    """Every registered provider feature, with its backends and active flag.

    This is the Dev Tools providers panel: the registry already groups by
    feature, so the shell can render one row per feature and switch through
    :func:`set_provider` without opening the mods dialog. Each backend also
    carries the ``command`` it owns (``None`` when it has none), which is what
    lets the shell disable the losing backend's command-list entry. The order is
    the registry's registration order.
    """
    features = {}
    for manifest in FerroCADGui.providers():
        features.setdefault(manifest["feature"], []).append(
            {
                "backend": manifest["backend"],
                "label": manifest["label"],
                "active": bool(manifest["active"]),
                "command": manifest["command"],
            }
        )
    return _json(
        [
            {"feature": feature, "providers": providers}
            for feature, providers in features.items()
        ]
    )


def provider_skin(payload_json: str) -> str:
    """One feature's provider-supplied WGSL source, for the shell to build.

    The payload is ``{"feature": "gizmo"}``. This is how a provider's material
    program reaches the shell: :func:`FerroCADGui.providerSkin` answers with the
    **active** backend's source, so a provider switch makes the shell ask again
    instead of drawing the outgoing skin. The result is ``{"source": "…"}``, or
    ``{"source": null}`` when no skin was supplied and the host should draw its
    native material.

    An empty or malformed payload means "no feature" and answers
    ``{"source": null}``: the shell calls this across the interpreter boundary
    and has no exception path for it.
    """
    try:
        payload = json.loads(payload_json)
        feature = str(payload.get("feature") or "")
    except Exception:  # noqa: BLE001 - a bad payload means "no feature"
        feature = ""
    source = FerroCADGui.providerSkin(feature) if feature else None
    return _json({"source": source})


def _axis_view_request():
    """The ``{"view": …}`` request for the current axis settings.

    The composition is Gui policy: ``FerroCAD.Axis.apply()`` describes the native
    triad and the active provider's ``axis.overlay`` claim says whether it draws
    the axis itself. Both live in :func:`FerroCADGui.axisViewRequest`; this bridge
    only forwards it.
    """
    return FerroCADGui.axisViewRequest()


def set_provider(payload_json: str) -> str:
    """Switch one feature's active provider from the shell's popover.

    The payload is ``{"feature": "grid", "backend": "coin"}``. The registry
    validates the pair, persists the choice and runs the outgoing ``deactivate``
    and incoming ``activate`` callbacks, which answer with the ``{"view": …}``
    request the shell repaints from. This bridge only marshals the request and
    folds the registry result into the command-outcome shape: ``ok``, ``error``
    (the callback errors, joined), ``status`` and ``view``.

    A malformed payload or an unknown feature/backend is reported, never raised:
    the shell calls this across the interpreter boundary and has no exception
    path for it.
    """
    try:
        payload = json.loads(payload_json)
        feature = str(payload.get("feature") or "")
        backend = str(payload.get("backend") or "")
    except Exception as exc:  # noqa: BLE001 - a bad payload is a result, not a crash
        return _json({"ok": False, "error": str(exc), "status": "", "view": {}})

    try:
        result = FerroCADGui.setActiveProvider(feature, backend)
    except Exception as exc:  # noqa: BLE001 - an unknown pair is a result too
        return _json({"ok": False, "error": str(exc), "status": "", "view": {}})

    errors = result.get("errors") or []
    return _json(
        {
            "ok": bool(result.get("ok", True)),
            "error": "; ".join(str(error) for error in errors),
            "status": str(result.get("status") or ""),
            "view": dict(result.get("view") or {}),
        }
    )


def release_provider(feature: str) -> str:
    """Deactivate a feature's applied provider without selecting another.

    The composed runtime calls this when a feature changes hands between hosts:
    the host that was drawing cannot select the incoming backend (it does not
    list it), so the chain asks it to run its own ``deactivate`` and release the
    native-layer claim. The persisted choice is untouched, so switching back is
    lossless. Returns the command-outcome shape, with any callback errors joined
    under ``error``.
    """
    try:
        released = FerroCADGui.deactivateProvider(str(feature or ""))
    except Exception as exc:  # noqa: BLE001 - a result, not a crash
        return _json({"ok": False, "error": str(exc), "status": "", "view": {}})
    errors = released.get("errors") or []
    return _json(
        {
            "ok": bool(released.get("ok", True)),
            "error": "; ".join(str(error) for error in errors),
            "status": str(released.get("status") or ""),
            "view": dict(released.get("view") or {}),
        }
    )


def refresh_providers(feature: str) -> str:
    """Ask a feature's active backend to re-read the shared state.

    The shell calls this once its viewport exists. A provider's ``activate`` runs
    on a document activation *inside* Python, and the ``{"view": …}`` request it
    returns never reaches the shell — so a persisted Coin grid was selected but
    never claimed ``grid_overlay``, and the native grid kept drawing underneath it.
    ``refreshProviders`` re-runs the same callback without switching providers, so
    the claim arrives at the viewport that will use it. Idempotent: a later switch
    or toggle simply supersedes it.
    """
    try:
        refreshed = FerroCADGui.refreshProviders(str(feature or ""))
    except Exception as exc:  # noqa: BLE001 - a result, not a crash
        return _json({"ok": False, "error": str(exc), "status": "", "view": {}})
    errors = refreshed.get("errors") or []
    return _json(
        {
            "ok": bool(refreshed.get("ok", True)),
            "error": "; ".join(str(error) for error in errors),
            "status": str(refreshed.get("status") or ""),
            "view": dict(refreshed.get("view") or {}),
        }
    )


class _GridCommand:
    """``App_ToggleGrid`` — show or hide the reference grid.

    ``FerroCAD.Grid.enabled`` is the one grid switch; this command owns it and
    returns the view request derived from it. The native ground follows ``grid``
    and a provider that draws the grid itself (a shader overlay) is asked to
    re-read the switch through :func:`FerroCADGui.refreshProviders`, so the check
    mark, the store and the drawn grid cannot disagree. ``IsChecked`` reads the
    snapshot the shell mirrors back from the returned request.
    """

    def GetResources(self):
        return _catalog_resources("App_ToggleGrid")

    def IsChecked(self):
        return bool(FerroCADGui.ViewState.grid)

    def Activated(self):
        grid = FerroCAD.Grid
        grid.enabled = not grid.enabled
        return _grid_view_request()


class _AxisCrossCommand:
    """``App_ToggleAxisCross`` — show or hide the world axis cross (presentation only).

    Upstream's equivalent is ``Std_ToggleAxisCross``. It is a checkable ``view`` request
    and is **independent of the grid**: one is orientation, the other placement.
    """

    def GetResources(self):
        return _catalog_resources("App_ToggleAxisCross")

    def IsChecked(self):
        return bool(FerroCADGui.ViewState.axis_cross)

    def Activated(self):
        axis = getattr(FerroCAD, "Axis", None)
        if axis is None:
            # Upstream/headless builds without the semantic axis capability keep
            # the original presentation-only request.
            return {"view": {"axis_cross": not FerroCADGui.ViewState.axis_cross}}
        axis.enabled = not axis.enabled
        return _axis_view_request()


class _GizmoCommand:
    """``App_ToggleGizmo`` — show or hide the transform gizmo.

    ``FerroCAD.Gizmo.enabled`` is the one gizmo switch; this command owns it and
    returns the partial ``{"view": {"gizmo": {"enabled": …}}}`` request the
    shell applies. ``IsChecked`` reads the same store, so the header pill's dot,
    the popover row and the drawn handles cannot disagree. The gizmo has no
    shell-mirrored ``ViewState`` field (unlike the grid and axis cross), so the
    semantic store is the check mark's source of truth.
    """

    def GetResources(self):
        return _catalog_resources("App_ToggleGizmo")

    def IsChecked(self):
        gizmo = getattr(FerroCAD, "Gizmo", None)
        return bool(gizmo.enabled) if gizmo is not None else False

    def Activated(self):
        gizmo = getattr(FerroCAD, "Gizmo", None)
        if gizmo is None:
            return {"status": "gizmo appearance is unavailable in this build"}
        enabled = not gizmo.enabled
        gizmo.enabled = enabled
        return {"view": {"gizmo": {"enabled": enabled}}}


class _ReloadAxisSettingsCommand:
    """``App_ReloadAxisSettings`` — apply the axis preferences without a restart.

    The values are read and validated by :data:`FerroCAD.Axis` from the native
    provider's group (``User parameter:BaseApp/Preferences/Mods/axis/ferrocad``),
    so this is the same request ``App_ToggleAxisCross`` and ``Settings/Axis``
    describe, including the active provider's overlay claim.
    """

    def GetResources(self):
        return {
            "MenuText": "Reload axis settings",
            "ToolTip": "Apply the axis preferences",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "axis",
            "FerroCAD_Parent": "App_ToggleAxisCross",
        }

    def Activated(self):
        if getattr(FerroCAD, "Axis", None) is None:
            # Upstream/headless builds without the semantic axis capability keep
            # the original presentation-only request.
            return {"view": {"axis_cross": bool(FerroCADGui.ViewState.axis_cross)}}
        return _axis_view_request()


FreeCADGui.addCommand("App_ReloadAxisSettings", _ReloadAxisSettingsCommand())


class _AxisSettingsCommand:
    """``View_AxisSettings`` — select the ``Settings/Axis`` node.

    The axis popover's one settings row, mirroring ``View_GridSettings``. With an
    axis provider registered the provider-advertised rows are the settings
    surface, so this returns the ``select`` directive; with none it reports
    instead of opening an empty dialog, since the axis feature only exists as a
    provider.
    """

    def GetResources(self):
        return {
            "MenuText": "Axis settings",
            "ToolTip": "Edit the axis cross",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "axis",
            "FerroCAD_Parent": "App_ToggleAxisCross",
        }

    def Activated(self):
        if FerroCADGui.providers(_AXIS_FEATURE):
            return {"select": _AXIS_SETTINGS_NODE}
        return {"status": "no axis provider is registered"}


FreeCADGui.addCommand("View_AxisSettings", _AxisSettingsCommand())


class _ResetAppearanceCommand:
    """``App_Reset<Feature>Appearance`` — restore the edition's appearance preset.

    The Python surface is :func:`FerroCADGui.resetAppearance`; this class only
    names the command a settings-surface button runs. The view request it returns
    is what repaints the shell, so a button must execute the command (rather than
    a generic property write) to close the loop.
    """

    feature = ""
    label = ""
    tooltip = ""
    surface = "hidden"
    parent = ""

    def GetResources(self):
        return {
            "MenuText": self.label,
            "ToolTip": self.tooltip,
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": self.surface,
            "FerroCAD_Parent": self.parent,
        }

    def Activated(self):
        result = FerroCADGui.resetAppearance(self.feature)
        if not result.get("ok"):
            detail = result.get("status") or "; ".join(result.get("errors") or [])
            return {"status": detail or "appearance reset failed"}
        return {"view": result.get("view") or {}, "status": result.get("status") or ""}


class _ResetGizmoAppearanceCommand(_ResetAppearanceCommand):
    """``App_ResetGizmoAppearance`` — the toy/parametric gizmo preset."""

    feature = "gizmo"
    label = "Reset gizmo appearance"
    tooltip = "Restore the edition's gizmo colours and sizes"


class _ResetAxisAppearanceCommand(_ResetAppearanceCommand):
    """``App_ResetAxisAppearance`` — the edition's axis-cross preset."""

    feature = "axis"
    label = "Reset axis appearance"
    tooltip = "Restore the edition's axis-cross colours and sizes"
    surface = "axis"
    parent = "App_ToggleAxisCross"


class _ResetGridAppearanceCommand(_ResetAppearanceCommand):
    """``App_ResetGridAppearance`` — the edition's grid preset."""

    feature = "grid"
    label = "Reset grid appearance"
    tooltip = "Restore the edition's grid colour and spacing"
    surface = "grid"
    parent = "App_ToggleGrid"


FreeCADGui.addCommand("App_ResetGizmoAppearance", _ResetGizmoAppearanceCommand())
FreeCADGui.addCommand("App_ResetAxisAppearance", _ResetAxisAppearanceCommand())
FreeCADGui.addCommand("App_ResetGridAppearance", _ResetGridAppearanceCommand())


class _GridSettingsCommand:
    """``View_GridSettings`` — select the ``Settings/Grid`` node.

    The settings card is the one grid-settings surface, and which half owns it does
    not change where the user lands: a registered provider's rows are the script's,
    and with none registered the document half answers the same node from the
    shell's view state, so both cases return the ``select`` directive.

    Opening a card requires a shell to open it in. The modal dialog (a thin client of
    :data:`FerroCAD.Grid`) is therefore the **headless** fallback — ``FreeCAD.GuiUp``
    is 0 in a console-only run, which is where a test or a script uses this command —
    and the only surface left when the ``FerroCAD`` facade is absent (a host that
    installs no semantics at all). A modal beside a
    card would be a second store for one feature: the card writes the presentation
    state and the modal writes the parameter group, and they can drift. A validation
    error stays in the modal (the callback raises ``ValueError`` and the facade
    reports it as the dialog's error).

    The row itself is a catalogue built-in (``catalog.rs``), so a host with no script
    half lists it too and answers it by naming the same node — the alternative was a
    header row that existed only where a Python half ran.
    """

    def GetResources(self):
        # A built-in: the label, tooltip, group, surface and parent are the generated
        # catalogue's, so the header row reads the same in every host (B13c).
        return _catalog_resources("View_GridSettings")

    def Activated(self):
        if (
            FerroCADGui.providers(_GRID_FEATURE)
            # `GuiUp` is the host's "a Gui is here" flag (1 on the desktop, 0 in the
            # headless harness). Read defensively: the RustPython bootstrap installs a
            # minimal `FreeCAD` with no `GuiUp` at all.
            or getattr(FreeCAD, "GuiUp", 0)
            or getattr(FerroCAD, "Grid", None) is None
        ):
            return {"select": _GRID_SETTINGS_NODE}
        grid = FerroCAD.Grid
        return {
            "title": "Grid settings",
            "accept": "Apply",
            "fields": [
                {
                    "name": "enabled",
                    "label": "Show grid",
                    "kind": "bool",
                    "value": grid.enabled,
                },
                {
                    "name": "color",
                    "label": "Colour",
                    "kind": "text",
                    "value": grid.color,
                },
                {
                    "name": "opacity",
                    "label": "Opacity",
                    "kind": "float",
                    "value": grid.opacity,
                    "min": 0.0,
                    "max": 1.0,
                },
                {
                    "name": "spacing",
                    "label": "Spacing (mm)",
                    "kind": "quantity",
                    "value": grid.spacing,
                    "min": 0.001,
                },
                {
                    "name": "shadows",
                    "label": "Shadows",
                    "kind": "bool",
                    "value": grid.shadows,
                },
                {
                    "name": "shadow_opacity",
                    "label": "Shadow opacity",
                    "kind": "float",
                    "value": grid.shadow_opacity,
                    "min": 0.0,
                    "max": 1.0,
                },
            ],
            "on_accept": _apply_grid_settings,
        }


def _apply_grid_settings(values):
    """Write a dialog's grid fields to ``FerroCAD.Grid`` and return its request."""
    grid = FerroCAD.Grid
    grid.enabled = bool(values.get("enabled", grid.enabled))
    grid.color = str(values.get("color", grid.color))
    grid.opacity = float(values.get("opacity", grid.opacity))
    grid.spacing = float(values.get("spacing", grid.spacing))
    grid.shadows = bool(values.get("shadows", grid.shadows))
    grid.shadow_opacity = float(values.get("shadow_opacity", grid.shadow_opacity))
    return _grid_view_request()


FreeCADGui.addCommand("View_GridSettings", _GridSettingsCommand())


class _ModsSettingsCommand:
    """``Mods_Settings`` — choose which mod backend provides a feature.

    Each registered feature becomes one ``enum`` field whose options are the
    providers' labels. Accepting calls :func:`FerroCADGui.setActiveProvider` for
    every feature that changed and returns the merged ``{"view": …}`` request,
    so the shell applies the old backend's ``deactivate`` and the new one's
    ``activate`` in the same repaint. With no registered providers it reports
    that instead of opening an empty dialog.
    """

    def GetResources(self):
        return {
            "MenuText": "Mods",
            "ToolTip": "Choose which mod provides each feature",
            "Group": "Edit",
            "CmdType": "ForEdit",
            "FerroCAD_Surface": "mods",
            "FerroCAD_DevOnly": "true",
        }

    def Activated(self):
        features = {}
        for provider in FerroCADGui.providers():
            features.setdefault(provider["feature"], []).append(provider)
        if not features:
            return {"status": "no mod providers are registered"}

        fields = []
        for feature, items in features.items():
            active = FerroCADGui.activeProvider(feature)
            current = next(
                (item for item in items if item["backend"] == active), items[0]
            )
            fields.append(
                {
                    "name": feature,
                    "label": feature.replace("_", " ").title(),
                    "kind": "enum",
                    "values": [item["label"] for item in items],
                    "value": current["label"],
                }
            )
        return {
            "title": "Mod providers",
            "accept": "Apply",
            "fields": fields,
            "on_accept": _apply_mod_settings,
        }


def _apply_mod_settings(values):
    """Switch every changed feature and return the shell's view request.

    A value may be a provider's label (what the dialog sends) or its backend id
    (what a script is likely to send); an unknown feature or value is reported,
    not fatal. Features that did not change run no callbacks.
    """
    view = {}
    changed = []
    problems = []
    for feature, choice in values.items():
        items = FerroCADGui.providers(feature)
        if not items:
            problems.append(str(feature))
            continue
        backend = None
        for item in items:
            if str(choice) in (item["label"], item["backend"]):
                backend = item["backend"]
                break
        if backend is None:
            problems.append("%s=%s" % (feature, choice))
            continue
        if backend == FerroCADGui.activeProvider(feature):
            continue
        result = FerroCADGui.setActiveProvider(feature, backend)
        view.update(result.get("view") or {})
        problems.extend(result.get("errors") or [])
        changed.append("%s: %s" % (feature, backend))

    if changed:
        status = "active provider: " + ", ".join(changed)
    elif problems:
        status = "unknown provider: " + ", ".join(problems)
    else:
        status = "no provider changed"
    if problems and changed:
        status += "; " + "; ".join(problems)
    if view:
        return {"view": view, "status": status}
    return {"status": status}


FreeCADGui.addCommand("Mods_Settings", _ModsSettingsCommand())


class _ReloadGridSettingsCommand:
    """``App_ReloadGridSettings`` — apply the grid preferences without a restart.

    The values are read and validated by :data:`FerroCAD.Grid` from the native
    provider's group (``User parameter:BaseApp/Preferences/Mods/grid/ferrocad``),
    so this is the same request ``View_GridSettings`` and ``Settings/Grid``
    describe. A radius of 0 restores the camera-derived extent.
    """

    def GetResources(self):
        return {
            "MenuText": "Reload grid settings",
            "ToolTip": "Apply the grid preferences",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "grid",
            "FerroCAD_Parent": "App_ToggleGrid",
        }

    def Activated(self):
        return _grid_view_request()


FreeCADGui.addCommand("App_ReloadGridSettings", _ReloadGridSettingsCommand())


class _StandardWorkplaneCommand:
    """One of the world-standard axis planes (``App_WorkplaneXY`` and siblings).

    The engine is Z-up, so the three standards are `XY` (top), `XZ` (front) and `YZ`
    (right), all anchored at the world origin. These are the explicit datum rows of
    the `WP` menu; the pill keeps showing which one is active.
    """

    def __init__(self, action, label, tooltip):
        self._action = action
        self._label = label
        self._tooltip = tooltip

    def GetResources(self):
        return {
            "MenuText": self._label,
            "ToolTip": self._tooltip,
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "workplane",
            "FerroCAD_Parent": "App_Workplane",
        }

    def Activated(self):
        return {"view": {"workplane": self._action}}


class _ViewPlaneWorkplaneCommand:
    """``App_WorkplaneCamera`` — adopt the camera's view plane.

    This is the “screen plane”: sketch the way the view is framed right now. It is a
    transient frame, so it follows the camera only until the next binding.
    """

    def GetResources(self):
        return {
            "MenuText": "View plane (Camera)",
            "ToolTip": "Work on the plane facing the camera",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "workplane",
            "FerroCAD_Parent": "App_Workplane",
        }

    def Activated(self):
        return {"view": {"workplane": "camera"}}


def _selected_subelements() -> list:
    """The selected sub-element names (empty when nothing below an object is picked)."""
    names = []
    for item in FreeCADGui.Selection.getSelectionEx():
        names.extend(getattr(item, "SubElementNames", None) or [])
    return names


class _SetWorkplaneCommand:
    """``App_SetWorkplane`` — make the selected planar face the workplane.

    The explicit counterpart of the ephemeral binding a creation tool makes when it
    starts on a face: it uses the face's own centroid and normal, so the plane is
    stable however the pointer got there. It also rides in the radial menu (``Set
    WP``), which is the in-situ way to bind the face under the cursor.
    """

    def GetResources(self):
        return {
            "MenuText": "Set from selection",
            "FerroCAD_Short": "Set WP",
            "ToolTip": "Use the selected planar face as the workplane",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "workplane",
            "FerroCAD_Parent": "App_Workplane",
            "FerroCAD_Wheel": True,
            # The two workplane verbs are one wedge that opens them. With only this one
            # available (a base-only build) the shell collapses the group into it, so
            # the ring is unchanged there.
            "FerroCAD_WheelGroup": "Workplane",
            "FerroCAD_Target": "face",
            "FerroCAD_Tone": "structural",
        }

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None and bool(_selected_subelements())

    def Activated(self):
        return {"view": {"workplane": "selection"}}


class _ActivateWorkplaneCommand:
    """``App_ActivateWorkplane`` — make the face under the pointer the workplane.

    Kept callable for scripts that bind the plane **while the pointer is over a
    face**, but it is not a menu row: a menu click moves the pointer off the face
    first, so the row could only ever report “no face under the pointer”. `Set from
    selection` is the menu path; the creation tools bind the same way on their first
    click with no command at all.
    """

    def GetResources(self):
        return {
            "MenuText": "Activate workplane",
            "ToolTip": "Bind the face under the pointer (script use)",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "hidden",
        }

    def Activated(self):
        return {"view": {"workplane": "activate"}}


class _ClearWorkplaneCommand:
    """``App_ClearWorkplane`` — return to the world `XY` plane.

    Callable for scripts; not a menu row, because `World XY (Top)` is the reset and two
    names for one action on the same menu is the plumbing this menu is replacing.
    """

    def GetResources(self):
        return {
            "MenuText": "Clear workplane",
            "ToolTip": "Return to the world XY plane",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "hidden",
        }

    def Activated(self):
        return {"view": {"workplane": "clear"}}


class _ViewWorkplaneCommand:
    """``App_ViewWorkplane`` — look down the active workplane's normal."""

    def GetResources(self):
        return _catalog_resources("App_ViewWorkplane")

    def Activated(self):
        return {"view": {"workplane": "view"}}


class _OffsetWorkplaneCommand:
    """``App_OffsetWorkplane`` — shift the active plane along its own normal.

    The plane keeps its orientation and its name; the origin moves along `n` (positive
    is along the normal, so `XY +25` is 25 mm up). This is the only way to move a
    standard datum off the global origin without binding a face, and it is what
    "offset from the origin" means for a plane.

    With a `distance` argument it applies directly (scripts); with none it opens a
    floating one-field HUD **and** asks the shell for the active plane's `+N` stem, so
    the same offset can be dragged or typed. The HUD's value is the session's total
    offset from where it opened: a drag has already applied part of it, so accepting a
    dragged value keeps the plane where the drag left it.
    """

    def GetResources(self):
        return {
            "MenuText": "Offset workplane…",
            "ToolTip": "Move the active workplane along its normal",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "workplane",
            "FerroCAD_Parent": "App_Workplane",
        }

    def Activated(self, distance=None):
        if distance is not None:
            return {"view": {"workplane": "offset", "workplane_offset": float(distance)}}
        return {
            "title": "Offset workplane",
            "accept": "Offset",
            # One transparent HUD beside the stem, no backdrop: the plane and the model
            # stay visible while the number is typed or dragged.
            "presentation": "float",
            # The shell's workplane-offset session (`ferrocad_stage::WORKPLANE_OFFSET_ID`):
            # it arms the `+N` stem, mirrors the drag into the field below, and ends the
            # stem with the HUD. `workplane_stem` is the structured directive; the older
            # `gizmo` spelling stays so a shell and facade of different vintages still
            # agree on which session this opens.
            "preview": "workplane_offset",
            "workplane_stem": True,
            "gizmo": "workplane_offset",
            "fields": [
                {
                    "name": "offset",
                    "label": "Offset along normal (mm)",
                    "kind": "quantity",
                    "value": 0.0,
                },
            ],
            "on_accept": _apply_workplane_offset,
        }


def _apply_workplane_offset(values):
    """Apply the offset HUD's one value as a view request.

    The value is the session's total offset, and a stem drag has already applied part
    of it: the shell applies only the remainder. Zero is a plain "keep what is there"
    and asks for nothing at all.
    """
    try:
        distance = float(values.get("offset") or 0.0)
    except (TypeError, ValueError):
        return {"status": "offset workplane: a number is required"}
    if distance == 0.0:
        return {"status": "workplane offset is unchanged"}
    return {"view": {"workplane": "offset", "workplane_offset": distance}}


class _ThreePointWorkplaneCommand:
    """``App_Workplane3Points`` — work on the plane through three picked points.

    The picks go to a native tool (``workplane_points``): a left-click plots a point,
    Backspace drops the last one, and Enter makes the picked triangle the workplane.
    Nothing is written to the document; the plane is transient viewport state.
    """

    def GetResources(self):
        return {
            "MenuText": "Pick 3 points…",
            "ToolTip": "Draw the workplane through three picked points",
            "Group": "View",
            "CmdType": "ForView",
            "FerroCAD_Surface": "workplane",
            "FerroCAD_Parent": "App_Workplane",
        }

    def Activated(self):
        return {"tool": "workplane_points"}


FreeCADGui.addCommand(
    "App_WorkplaneXY",
    _StandardWorkplaneCommand("world:xy", "World XY (Top)", "Work on the world XY plane"),
)
FreeCADGui.addCommand(
    "App_WorkplaneXZ",
    _StandardWorkplaneCommand("world:xz", "World XZ (Front)", "Work on the world XZ plane"),
)
FreeCADGui.addCommand(
    "App_WorkplaneYZ",
    _StandardWorkplaneCommand("world:yz", "World YZ (Side)", "Work on the world YZ plane"),
)
FreeCADGui.addCommand("App_WorkplaneCamera", _ViewPlaneWorkplaneCommand())
FreeCADGui.addCommand("App_SetWorkplane", _SetWorkplaneCommand())
FreeCADGui.addCommand("App_OffsetWorkplane", _OffsetWorkplaneCommand())
FreeCADGui.addCommand("App_Workplane3Points", _ThreePointWorkplaneCommand())
FreeCADGui.addCommand("App_ActivateWorkplane", _ActivateWorkplaneCommand())
FreeCADGui.addCommand("App_ClearWorkplane", _ClearWorkplaneCommand())


class _OpenCommand:
    """``App_Open`` — replace the document with a saved one.

    The GPUI shell owns the file dialog: it is the only layer with a window and a
    platform prompt (xdg-desktop-portal natively, a file input in the browser).
    This entry gives the command its label, accelerator and palette row; running
    it headlessly reports who owns the work.

    It has no viewport surface of its own: a file verb is not a creation tool, so
    it lives on the accelerator (``Ctrl+O``) and in the command palette, and the
    action dock keeps its space for the object verbs.
    """

    def GetResources(self):
        return _catalog_resources("App_Open")

    def IsActive(self):
        return True

    def Activated(self):
        return {"status": "open: the window owns the file dialog"}


class _SaveCommand:
    """``App_Save`` — write the active document to a file.

    Like ``App_Open``, the host owns the dialog and the filesystem; the engine's
    ``saveAs`` is what actually writes, and it records the file name so the next
    save does not prompt again. Reachable on ``Ctrl+S`` and in the palette.
    """

    def GetResources(self):
        return _catalog_resources("App_Save")

    def IsActive(self):
        return FreeCAD.ActiveDocument is not None

    def Activated(self):
        return {"status": "save: the window owns the file dialog"}


class _DevToggleToolsCommand:
    """``Dev_ToggleTools`` — open, focus or close the Dev Tools window.

    The GPUI shell handles the window itself (it is the only layer that can own one);
    this command is the registry entry every other path sees, and its ``Activated`` is
    the headless answer: with no GUI window there is nothing to toggle.
    """

    def GetResources(self):
        return _catalog_resources("Dev_ToggleTools")

    def IsActive(self):
        return True

    def Activated(self):
        return {"status": "dev tools: no GUI window to toggle"}


#: The built-in commands, by id → class.
#:
#: Their metadata lives in the generated catalogue; this table is what says *which*
#: registry entries are built-ins, so the drift test can compare it with
#: `catalog.json` in both directions. A command added here without the Rust table
#: (or the other way round) fails ``tests/test_commands.py``.
#:
#: Registration order is the wheel's compass order (the radial menu sorts by tone
#: stably), so ``App_Move`` and ``App_Rotate`` are registered with the object verbs
#: above; the loop below skips whatever is already in the registry.
_BUILTIN_COMMANDS = {
    "App_ToggleGrid": _GridCommand,
    "View_GridSettings": _GridSettingsCommand,
    "App_ToggleAxisCross": _AxisCrossCommand,
    "App_ViewWorkplane": _ViewWorkplaneCommand,
    "App_ToggleGizmo": _GizmoCommand,
    "Dev_ToggleTools": _DevToggleToolsCommand,
    "App_Open": _OpenCommand,
    "App_Save": _SaveCommand,
    "App_Move": _MoveCommand,
    "App_Rotate": _RotateCommand,
    "App_Undo": _UndoCommand,
    "App_Redo": _RedoCommand,
    "App_Fit": _FitCommand,
    "App_ToggleVisibility": _ToggleVisibilityCommand,
}

for _command_id, _command_class in _BUILTIN_COMMANDS.items():
    if _command_id in FreeCADGui.listCommands():
        # Registered with the object verbs, for the wheel's order.
        continue
    FreeCADGui.addCommand(_command_id, _command_class())

del _command_id, _command_class
