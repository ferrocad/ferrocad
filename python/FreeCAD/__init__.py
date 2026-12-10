"""A drop-in, Rust-backed stand-in for FreeCAD's Python ``App`` module.

The public surface mirrors the parts of upstream FreeCAD that headless scripts
touch::

    import FreeCAD
    doc = FreeCAD.newDocument("HelloWorld")
    obj = doc.addObject("App::FeaturePython", "Box")
    doc.recompute()

The implementation is the PyO3 extension ``ferrocad``, which binds the Rust
``ferrocad_core`` engine. The C++ PyCXX bindings are not involved at all.

``fc`` exposes the application too: the document registry, the active document and
FreeCAD-style unique naming all live in the Rust core
(``ferrocad_core::Application``). This facade mirrors the ``FreeCAD`` module surface
and keeps no state of its own.
"""

from __future__ import annotations

import builtins as _builtins  # the facade defines `open` (document); keep the builtin.
import importlib.machinery
import importlib.util
import json
import os
import sys
import tempfile
import weakref


def _builtin(name: str) -> bool:
    """Whether ``name`` is a module the host linked in as a built-in.

    A built-in is what an edition binary and a linked test harness register
    (``PyImport_AppendInittab``); anything found on ``sys.path`` is not.
    """
    try:
        spec = importlib.util.find_spec(name)
    except (ImportError, ValueError):
        return False
    return spec is not None and spec.loader is importlib.machinery.BuiltinImporter


def _part_is_builtin() -> bool:
    """Whether `Part` is registered as a built-in (the app's edition build).

    An edition links `ferrocad`, `Part`, `Mesh` and `MeshPart` into the binary, so
    they already share one core and `FreeCAD` must not import a second extension
    from disk. A host interpreter has no built-in `Part`; `importlib` then finds the
    `python/Part.py` shim (or nothing at all), and the combined extension is the
    right source for all four modules.
    """
    return _builtin("Part")


# Prefer the combined extension when the host has no built-in Part — but never when
# it already has a built-in `ferrocad`. That host linked its own core (a linked test
# harness, `ferrocad_toy --open`), and `ferrocad_combined` publishing over it would
# create a second one. It publishes `ferrocad`, `Part`, `Mesh` and `MeshPart` from
# one `.so`, so they share a document registry; a standalone `ferrocad.abi3.so`
# would give this facade a second core. A kernel-free build has neither, so the
# import is optional.
if not _part_is_builtin() and not _builtin("ferrocad"):
    try:
        import ferrocad_combined as _ferrocad_combined  # noqa: F401
        del _ferrocad_combined
    except ImportError:
        pass

import ferrocad as _fc

backend = "ferrocad"

# The value types are the native bindings of the engine. Both bindings provide every
# one of these — `ferrocad_py` (PyO3) natively, the wasm half's `ferrocad` module
# (`ferrocad_shell_pywasm/src/native.rs`) — so a missing name is an import-time error
# here, not a silently absent one.
Document = getattr(_fc, "Document", None)
DocumentObject = getattr(_fc, "DocumentObject", None)
Quantity = _fc.Quantity
StringHasher = _fc.StringHasher
StringID = _fc.StringID
Vector = _fc.Vector
Matrix = _fc.Matrix
Placement = _fc.Placement
Rotation = _fc.Rotation
TypeId = _fc.TypeId
BoundBox = _fc.BoundBox
Material = _fc.Material
Vector2d = _fc.Vector2d

GuiUp = 0
__version__ = _fc.__version__
_kernel_id = _fc._kernel_id

# Core/utility submodules (the M4 Base/Units/Console surface).
from . import Base, Units, Console

# The native ``ferrocad.ViewObject`` models the App-side appearance state. The
# line/point style properties Draft's ``SetStyle`` writes are installed on the
# class here, so a headless ``obj.ViewObject.LineColor = ...`` sets and reads
# back (see ``_view_style`` for why they are not native yet).
from . import _view_style as _view_style

_view_style.install()

ScaleType = Base.ScaleType

addDocumentObserver = _fc.addDocumentObserver
removeDocumentObserver = _fc.removeDocumentObserver

# The document registry (which documents are open, which is active, FreeCAD-style
# unique naming) lives in the Rust core; `fc` exposes it, so the facade keeps no
# state of its own.


def _notify_document(event, name):
    """Deliver one document event to the GUI slot, when it is loaded.

    The App facade never imports the GUI layer: a headless script or an App-only
    session keeps ``FerroCADGui``/``FreeCADGui`` out of ``sys.modules``. When a
    host (the shell) or a test already imported ``FerroCADGui``, its document
    observers hear the event. That slot is ``FerroCADGui.addDocumentListener``;
    ``FreeCADGui.addDocumentObserver`` forwards to it.

    Deactivation fires while the outgoing document is still open and active, so
    a provider can detach a per-document attachment (the Coin grid) before the
    document disappears.
    """
    gui = sys.modules.get("FerroCADGui")
    dispatch = getattr(gui, "_document_event", None) if gui is not None else None
    if dispatch is not None:
        dispatch(event, name)


def newDocument(name=None, hidden=False, temp=False):
    previous = activeDocument()
    if previous is not None:
        _notify_document("deactivated", previous.Name)
    try:
        document = _fc.newDocument(name)
    except Exception:
        current = activeDocument()
        if previous is not None and current is not None and current.Name == previous.Name:
            _notify_document("activated", previous.Name)
        raise
    _notify_document("created", document.Name)
    _notify_document("activated", document.Name)
    return document

def open(name, hidden=False, temporary=False):
    return openDocument(name, hidden, temporary)

# Upstream alias (`FreeCAD.openDocument(path)`).
def openDocument(path, hidden=False, temporary=False):
    previous = activeDocument()
    if previous is not None:
        _notify_document("deactivated", previous.Name)
    try:
        document = _fc.openDocument(path)
    except Exception:
        current = activeDocument()
        if previous is not None and current is not None and current.Name == previous.Name:
            _notify_document("activated", previous.Name)
        raise
    _notify_document("created", document.Name)
    _notify_document("activated", document.Name)
    return document

def closeDocument(name):
    document = _fc.getDocument(name)
    if document is None:
        raise ValueError("no document named '%s'" % name)
    current = activeDocument()
    if current is not None and current.Name == document.Name:
        _notify_document("deactivated", document.Name)
    _fc.closeDocument(name)
    _view_style.forget_document(document.Name)
    _notify_document("closed", document.Name)

def getDocument(name):
    return _fc.getDocument(name)

def setActiveDocument(name):
    document = _fc.getDocument(name)
    current = activeDocument()
    switching = document is not None and (
        current is None or current.Name != document.Name
    )
    if switching and current is not None:
        _notify_document("deactivated", current.Name)
    _fc.setActiveDocument(name)
    if switching:
        _notify_document("activated", document.Name)

def listDocuments():
    return _fc.listDocuments()

def activeDocument():
    return _fc.activeDocument()

def Version():
    return __version__.split(".") + ["rust-fc", ""]

# App-level build configuration. Upstream fills this from CMake; tests read it as
# ``"BUILD_X" in FreeCAD.__cmake__``. We build no optional module in-tree, so it is
# empty (every optional-module test is skipped).
__cmake__: dict = {}


def getResourceDir():
    """The FerroCAD resource root (upstream's ``<prefix>/share``).

    The result ends with the platform separator: upstream callers concatenate a
    relative path directly (``App.getResourceDir() + "Mod/TechDraw/..."``).
    Workbench data lives under ``Mod/`` here, mirroring FreeCAD's install layout.
    """
    import os

    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    return os.path.join(root, "")


def getHomePath():
    """The FreeCAD installation root (upstream's ``App.getHomePath()``).

    This is the directory that owns the ``Mod`` workbench tree. A workbench
    imported from a source checkout names that root (upstream's
    ``<home>/Mod/Draft/__init__.py``); otherwise this facade's own root is the
    home, the same root :func:`getResourceDir` reports. The result ends with the
    platform separator, as upstream's does.
    """
    import os
    import sys

    for name in ("Draft", "Part", "Import", "Mesh"):
        module = sys.modules.get(name)
        path = getattr(module, "__file__", None)
        if not path:
            continue
        directory = os.path.dirname(os.path.abspath(path))
        # At most `<home>/Mod/<workbench>/<module>.py`; do not wander above it.
        for _ in range(3):
            if os.path.basename(directory) == "Mod":
                return os.path.join(os.path.dirname(directory), "")
            parent = os.path.dirname(directory)
            if parent == directory:
                break
            directory = parent

    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    return os.path.join(root, "")


__all__ = [
    "Version",
    "newDocument",
    "closeDocument",
    "getDocument",
    "listDocuments",
    "openDocument",
    "activeDocument",
    "Document",
    "DocumentObject",
    "ActiveDocument",
    "backend",
    "ParamGet",
    "ParameterGrp",
    "ScaleType",
    "writeRecoverySnapshotToTransientDir",
]


def __getattr__(name):
    # PEP 562: resolved lazily because the active document changes over time.
    if name == "ActiveDocument":
        return activeDocument()
    raise AttributeError("module 'FreeCAD' has no attribute '%s'" % name)


# ---------------------------------------------------------------------------
# Parameters (App-level config store) — typed values and nested groups, backed
# by memory alone until a file is configured.
#
# The file backend is opt-in: an explicit path through
# ``FerroCAD.set_parameter_file``, else ``FERROCAD_PARAM_FILE``, else the
# platform config file in a GUI session only. Headless tests therefore stay in
# memory and never touch a user's config.
# ---------------------------------------------------------------------------

# root path -> {"values": {(group, name, kind): value}, "groups": {group, ...},
#                "handles": {group: [weakref to each live ParameterGrp]}}
_parameter_stores = {}

#: The version written to (and accepted from) the JSON parameter file.
_PARAM_FILE_VERSION = 1

#: Top-level keys the file format defines. Anything else is ignored with a
#: single report, so a newer FerroCAD file still loads what we understand.
_PARAM_FILE_KEYS = frozenset({"version", "values", "groups"})

#: The path set by ``FerroCAD.set_parameter_file``; ``None`` means "resolve
#: through the environment/default" in :func:`_parameter_file_path`.
_PARAM_FILE_EXPLICIT = None

#: Lazy-load and report-once bookkeeping. ``path``/``loaded`` make the first
#: ``ParamGet`` load the configured file exactly once per configured path.
_PARAM_FILE_STATE = {"path": None, "loaded": False, "reported": set()}


def _parameter_file_path():
    """The parameter file in use, or ``None`` while the store is memory-only.

    An explicit path wins, then ``FERROCAD_PARAM_FILE``, then the platform
    config file. The default is enabled only when ``FreeCAD.GuiUp`` is truthy,
    so a headless process never writes to the user's real configuration.
    """
    if _PARAM_FILE_EXPLICIT is not None:
        return _PARAM_FILE_EXPLICIT

    environment = os.environ.get("FERROCAD_PARAM_FILE")
    if environment:
        return os.path.abspath(os.path.expanduser(environment))

    if not GuiUp:
        return None

    base = os.environ.get("XDG_CONFIG_HOME")
    if not base:
        base = os.path.join(os.path.expanduser("~"), ".config")
    return os.path.join(base, "ferrocad", "parameters.json")


def _configure_parameter_file(path):
    """Set the file backend (``None``/``""`` clears the explicit path).

    This is the private half of ``FerroCAD.set_parameter_file``. Loading stays
    lazy: the next ``ParamGet`` reads the file. Calling it again with the same
    path re-arms the load, which is how a restart is simulated in tests.
    """
    if path is None or path == "":
        explicit = None
    else:
        explicit = os.path.abspath(os.path.expanduser(os.fspath(path)))
    global _PARAM_FILE_EXPLICIT
    _PARAM_FILE_EXPLICIT = explicit
    _PARAM_FILE_STATE["path"] = None
    _PARAM_FILE_STATE["loaded"] = False


def _report_parameter_file(path, kind, detail):
    """Report one parameter-file problem per path and kind."""
    key = (path, kind)
    if key in _PARAM_FILE_STATE["reported"]:
        return
    _PARAM_FILE_STATE["reported"].add(key)
    print("FreeCAD: parameter file %s: %s" % (path, detail), file=sys.stderr)


def _raw_param_store(root):
    """The in-memory store for ``root``, without triggering a file load."""
    store = _parameter_stores.setdefault(root, {"values": {}, "groups": set()})
    store.setdefault("handles", {})
    return store


def _param_store(root):
    _load_parameter_file()
    return _raw_param_store(root)


def _read_parameter_file(path):
    """The parameter file's text, or ``None`` when it does not exist.

    A host supplies its own pair of these when it has no ordinary filesystem (the
    wasm half overrides them with the native module's Rust I/O); this default is the
    one a normal Python process uses.
    """
    try:
        with _builtins.open(path, "r", encoding="utf-8") as handle:
            return handle.read()
    except FileNotFoundError:
        return None


def _write_parameter_file(path, text):
    """Replace the parameter file with ``text``, atomically."""
    directory = os.path.dirname(path) or "."
    os.makedirs(directory, exist_ok=True)
    descriptor, temporary = tempfile.mkstemp(
        prefix=".parameters-", suffix=".json", dir=directory
    )
    try:
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            handle.write(text)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, path)
    finally:
        try:
            os.unlink(temporary)
        except OSError:
            pass


def _load_parameter_file():
    """Merge the configured file into memory, once per configured path.

    A missing file is a normal first run. An unreadable or corrupt file starts
    empty, is reported once, and is overwritten only by the next mutation.
    Unknown top-level keys are ignored with a single report.
    """
    path = _parameter_file_path()
    if path is None:
        return
    state = _PARAM_FILE_STATE
    if state["loaded"] and state["path"] == path:
        return
    state["path"] = path
    state["loaded"] = True

    try:
        text = _read_parameter_file(path)
    except (OSError, ValueError) as exc:
        _report_parameter_file(path, "read", "cannot read it (%s); starting empty" % exc)
        return
    if text is None:
        return
    try:
        data = json.loads(text)
    except ValueError as exc:
        _report_parameter_file(path, "read", "cannot read it (%s); starting empty" % exc)
        return

    if not isinstance(data, dict):
        _report_parameter_file(path, "format", "the root is not a JSON object; starting empty")
        return

    extra = sorted(set(data) - _PARAM_FILE_KEYS)
    if extra:
        _report_parameter_file(
            path, "keys", "ignoring unknown key(s): %s" % ", ".join(extra)
        )

    if data.get("version") != _PARAM_FILE_VERSION:
        _report_parameter_file(
            path,
            "version",
            "unsupported version %r; starting empty" % (data.get("version"),),
        )
        return

    raw_groups = data.get("groups", [])
    raw_values = data.get("values", [])
    if not isinstance(raw_groups, list) or not isinstance(raw_values, list):
        _report_parameter_file(
            path, "format", "'groups' and 'values' must be lists; starting empty"
        )
        return

    for entry in raw_groups:
        if not isinstance(entry, dict):
            _report_parameter_file(path, "groups", "ignoring malformed group entries")
            continue
        root, group = entry.get("root"), entry.get("path")
        if not isinstance(root, str) or not isinstance(group, str):
            _report_parameter_file(path, "groups", "ignoring malformed group entries")
            continue
        _raw_param_store(root)["groups"].add(_collapse(group))

    for entry in raw_values:
        if not isinstance(entry, dict):
            _report_parameter_file(path, "values", "ignoring malformed value entries")
            continue
        root = entry.get("root")
        group = entry.get("group")
        name = entry.get("name")
        kind = entry.get("kind")
        value = entry.get("value")
        if (
            not isinstance(root, str)
            or not isinstance(group, str)
            or not isinstance(name, str)
            or not isinstance(kind, str)
            or not isinstance(value, (bool, int, float, str))
        ):
            _report_parameter_file(path, "values", "ignoring malformed value entries")
            continue
        group = _collapse(group)
        store = _raw_param_store(root)
        store["values"][(group, name, kind)] = value
        store["groups"].add(group)


def _save_parameter_file():
    """Atomically write the whole store to the configured file.

    A no-op when no file is configured. A write failure is reported once and
    leaves the previous file untouched (the temp file is removed).
    """
    path = _parameter_file_path()
    if path is None:
        return

    groups = []
    values = []
    for root, store in _parameter_stores.items():
        for group in sorted(store["groups"]):
            groups.append({"root": root, "path": group})
        for (group, name, kind), value in store["values"].items():
            values.append(
                {
                    "root": root,
                    "group": group,
                    "name": name,
                    "kind": kind,
                    "value": value,
                }
            )
    data = {"version": _PARAM_FILE_VERSION, "groups": groups, "values": values}
    text = json.dumps(data, ensure_ascii=False, indent=2) + "\n"

    try:
        _write_parameter_file(path, text)
    except (OSError, TypeError, ValueError) as exc:
        _report_parameter_file(path, "write", "cannot save it (%s)" % exc)


def _collapse(path):
    return "/".join(part for part in path.split("/") if part)


class ParameterGrp:
    """An in-memory stand-in for ``Base.ParameterGrp`` (typed, nested groups)."""

    def __init__(self, path=""):
        path = path.strip("/")
        if ":" in path:
            root, _, rest = path.partition(":")
        else:
            root, rest = path, ""
        self._init(root, rest.strip("/"), _param_store(root))

    def _init(self, root, group, store):
        self._root = root
        self._group = group
        self._store = store
        store["groups"].add(group)
        # Upstream FreeCAD keeps a group alive while a Python handle references it
        # (`BaseTests.testGroup`), so remember every live handle.
        store.setdefault("handles", {}).setdefault(group, []).append(weakref.ref(self))

    def _full(self, sub):
        return (self._group + "/" + sub) if self._group else sub

    def _get(self, name, kind, default):
        return self._store["values"].get((self._group, name, kind), default)

    def _set(self, name, kind, value):
        # A write re-creates a group removed with `RemGroup`, matching FreeCAD.
        self._store["groups"].add(self._group)
        self._store["values"][(self._group, name, kind)] = value
        _save_parameter_file()

    def _rem(self, name, kind):
        key = (self._group, name, kind)
        if key in self._store["values"]:
            del self._store["values"][key]
            _save_parameter_file()

    def _names(self, kind):
        """The names in this group with a value of `kind`, in insertion order."""
        return [
            name
            for (group, name, entry_kind) in self._store["values"]
            if group == self._group and entry_kind == kind
        ]

    # -- groups -------------------------------------------------------------
    def GetGroup(self, name, _store=None, _group=None):
        sub = _collapse(name)
        if not sub:
            raise ValueError("empty group name")
        child = ParameterGrp.__new__(ParameterGrp)
        child._init(self._root, self._full(sub), self._store)
        return child

    def GetGroupName(self):
        return self._group.split("/")[-1] if self._group else ""

    def GetGroups(self):
        """The immediate sub-group names (FreeCAD `GetGroups`)."""
        prefix = self._group + "/" if self._group else ""
        names = set()
        for group in self._store["groups"]:
            if group == self._group or not group.startswith(prefix):
                continue
            rest = group[len(prefix) :]
            if rest and "/" not in rest:
                names.add(rest)
        return sorted(names)

    def HasGroup(self, name):
        return self._full(_collapse(name)) in self._store["groups"]

    def RemGroup(self, name):
        """Remove a child group, unless a live handle still references it.

        Upstream FreeCAD defers the deletion of a **referenced** group; the
        conformance suite asserts it (`BaseTests.ParameterTestCase.testGroup`).
        A live `ParameterGrp` handle for the group or any descendant therefore
        keeps it alive. With no live handle, its values and descendants go.
        """
        target = self._full(_collapse(name))
        handles = self._store.setdefault("handles", {})
        referenced = False
        for group, refs in list(handles.items()):
            if group != target and not group.startswith(target + "/"):
                continue
            alive = [ref for ref in refs if ref() is not None]
            handles[group] = alive
            referenced = referenced or bool(alive)
        if referenced:
            return

        values = self._store["values"]
        changed = False
        for key in list(values):
            group = key[0]
            if group == target or group.startswith(target + "/"):
                del values[key]
                changed = True
        groups = self._store["groups"]
        for group in list(groups):
            if group == target or group.startswith(target + "/"):
                groups.discard(group)
                changed = True
        if changed:
            _save_parameter_file()

    def Clear(self):
        group = self._group
        changed = False
        for key in list(self._store["values"]):
            if group == "" or key[0] == group or key[0].startswith(group + "/"):
                del self._store["values"][key]
                changed = True
        if changed:
            _save_parameter_file()

    # -- typed accessors ----------------------------------------------------
    def GetInt(self, name, default=0):
        return int(self._get(name, "int", default))

    def SetInt(self, name, value):
        self._set(name, "int", int(value))

    def RemInt(self, name):
        self._rem(name, "int")

    def GetInts(self):
        """Names with an int value in this group (FreeCAD returns names)."""
        return self._names("int")

    def GetUnsigned(self, name, default=0):
        value = self._get(name, "int", None)
        return default if value is None else int(value) & 0xFFFFFFFF

    def GetUnsigneds(self):
        """Names with an unsigned value in this group (FreeCAD returns names)."""
        return self._names("int")

    def SetUnsigned(self, name, value):
        self._set(name, "int", int(value) & 0xFFFFFFFF)

    def RemUnsigned(self, name):
        self._rem(name, "int")

    def GetBool(self, name, default=False):
        return bool(self._get(name, "bool", default))

    def SetBool(self, name, value):
        self._set(name, "bool", bool(value))

    def RemBool(self, name):
        self._rem(name, "bool")

    def GetBools(self):
        """Names with a bool value in this group (FreeCAD returns names)."""
        return self._names("bool")

    def GetFloat(self, name, default=0.0):
        return float(self._get(name, "float", default))

    def SetFloat(self, name, value):
        self._set(name, "float", float(value))

    def RemFloat(self, name):
        self._rem(name, "float")

    def GetFloats(self):
        """Names with a float value in this group (FreeCAD returns names)."""
        return self._names("float")

    def GetString(self, name, default=""):
        return str(self._get(name, "string", default))

    def SetString(self, name, value):
        self._set(name, "string", str(value))

    def RemString(self, name):
        self._rem(name, "string")

    def GetStrings(self):
        """Names with a string value in this group (FreeCAD returns names)."""
        return self._names("string")

    # -- import / export ----------------------------------------------------
    def Export(self, path):
        import json

        data = {}
        group = self._group
        for (g, name, kind), value in self._store["values"].items():
            if g == group or g.startswith(group + "/"):
                rel = g[len(group):].lstrip("/")
                data["%s\t%s\t%s" % (rel, name, kind)] = value
        with _builtins.open(path, "w", encoding="utf-8") as handle:
            json.dump(data, handle)

    def Import(self, path):
        import json

        with _builtins.open(path, "r", encoding="utf-8") as handle:
            data = json.load(handle)
        group = self._group
        for key, value in data.items():
            rel, name, kind = key.split("\t")
            target = (group + "/" + rel) if rel else group
            self._store["values"][(target, name, kind)] = value
            self._store["groups"].add(target)
        if data:
            _save_parameter_file()

    def __repr__(self):
        return "<ParameterGrp '%s:%s'>" % (self._root, self._group)


def ParamGet(path="", create=True):
    """Return the parameter group rooted at ``path``.

    Values live in memory until a file is configured (see
    ``FerroCAD.parameter_file`` / ``FerroCAD.set_parameter_file``); the first
    call after configuration loads that file.
    """
    return ParameterGrp(path)


# ---------------------------------------------------------------------------
# Recovery snapshots (App-level; writes metadata + document to the transient
# directory of a document).
# ---------------------------------------------------------------------------


def _xml_escape(text):
    return (
        str(text)
        .replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace('"', "&quot;")
        .replace("'", "&apos;")
    )


def _document_xml(doc):
    """A minimal ``Document.xml`` body for a recovery snapshot."""
    parts = ['<?xml version="1.0" encoding="utf-8"?>', "<Document>"]
    for obj in doc.Objects:
        parts.append(
            '  <Object name="%s" type="%s" />' % (_xml_escape(obj.Name), _xml_escape(obj.TypeId))
        )
    parts.append("</Document>")
    return "\n".join(parts) + "\n"


def writeRecoverySnapshotToTransientDir(doc, compressed=True):
    """Write a recovery snapshot (metadata + document) to ``doc.TransientDir``.

    Raises ``RuntimeError`` while a transaction is open (see
    ``Document.canWriteRecoverySnapshot``).
    """
    if not doc.canWriteRecoverySnapshot():
        raise RuntimeError("cannot write a recovery snapshot while a transaction is open")

    import os
    import zipfile

    transient = doc.TransientDir
    os.makedirs(transient, exist_ok=True)

    metadata = os.path.join(transient, "fc_recovery_file.xml")
    with _builtins.open(metadata, "w", encoding="utf-8") as handle:
        handle.write('<?xml version="1.0" encoding="utf-8"?>\n')
        handle.write("<AutoRecovery>\n")
        handle.write("  <Label>%s</Label>\n" % _xml_escape(doc.Label))
        handle.write("  <FileName>%s</FileName>\n" % _xml_escape(doc.FileName))
        handle.write("</AutoRecovery>\n")

    document_xml = _document_xml(doc)
    if compressed:
        archive = os.path.join(transient, "fc_recovery_file.fcstd")
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as recovery:
            recovery.writestr("Document.xml", document_xml)
    else:
        uncompressed = os.path.join(transient, "fc_recovery_files")
        os.makedirs(uncompressed, exist_ok=True)
        with _builtins.open(os.path.join(uncompressed, "Document.xml"), "w", encoding="utf-8") as handle:
            handle.write(document_xml)

    return True


class PropertyType:
    """Property type bit flags (``FreeCAD.PropertyType.*``)."""

    Prop_None = 0
    Prop_ReadOnly = 1
    Prop_Transient = 2
    Prop_Hidden = 4
    Prop_Output = 8
    Prop_NoRecompute = 16
    Prop_NoPersist = 32


# --- the shared document classes -------------------------------------------------
#
# The Python-visible document classes, written once over `ferrocad.call`. Both engines
# expose that typed protocol, so `Document`/`DocumentObject` here are the one
# implementation shared code uses; the native classes remain the primitive they drive.
# Installed as `FreeCAD._shared` so a script can adopt it today while the facade still
# returns the native objects.


def _shared_call(request):
    """Run one protocol request against the document.

    The binding's `dispatch` takes and returns Python values, so a request costs no
    `json.dumps`/`json.loads`; `call` is the text form the JS half speaks and stays as
    the fallback for a build without `dispatch`.
    """
    dispatch = getattr(_fc, "dispatch", None)
    if dispatch is not None:
        reply = dispatch(request)
    else:
        reply = json.loads(_fc.call(json.dumps(request)))
    if not reply.get("ok"):
        raise ValueError(reply.get("error", "the document call failed"))
    return reply.get("result")


def _shared_value_to_json(value):
    """A Python value as the protocol's JSON. The type of a list (choices, a colour, a
    float list) is decided by the property on the Rust side, not here."""
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, dict):
        # A protocol value the script already holds — a shape or mesh handle.
        if "$" in value:
            return value
        raise TypeError("a dict is not a property value; pass a shape handle")
    # A shared wrapper (`Part.Shape`, `Mesh.Mesh`) carries the protocol handle, so
    # `obj.Shape = shape` and `obj.Mesh = mesh` store it the same way assigning the
    # handle does. The classes are Python source, so this is duck typing rather than an
    # import: the facade must not depend on a workbench.
    handle = getattr(value, "_handle", None)
    if isinstance(handle, dict) and "$" in handle:
        return handle
    placement = getattr(_fc, "Placement", None)
    if placement is not None and isinstance(value, placement):
        base = value.Base
        rotation = value.Rotation
        return {
            "$": "placement",
            "base": [float(base.x), float(base.y), float(base.z)],
            "rotation": [float(component) for component in rotation.Q],
        }
    quantity = getattr(_fc, "Quantity", None)
    if quantity is not None and isinstance(value, quantity):
        return {"$": "quantity", "text": str(value)}
    vector = getattr(_fc, "Vector", None)
    if vector is not None and isinstance(value, vector):
        return {"$": "vector", "v": [value.x, value.y, value.z]}
    if hasattr(value, "Name") and hasattr(value, "Document"):
        return {"$": "object", "name": value.Name}
    if isinstance(value, (list, tuple)):
        return [_shared_value_to_json(item) for item in value]
    raise TypeError(f"cannot assign {type(value).__name__} to a property")


def _shared_json_to_py(value, document=None):
    """A protocol value as a Python one. A linked object belongs to `document` (the
    document the property was read from), never to whatever happens to be active."""
    if isinstance(value, dict):
        tag = value.get("$")
        if tag == "vector":
            components = value["v"]
            return _fc.Vector(components[0], components[1], components[2])
        if tag == "object":
            # Identity: a link reads the wrapper the document already handed out, so
            # `link.Base is doc.getObject(name)` holds. A dangling link is `None`.
            owner = document if document is not None else _active_shared()
            try:
                return owner.getObject(value["name"])
            except ValueError:
                return None
        if tag == "shape":
            # The shared `Part` class wraps the handle, so a script reads `obj.Shape` as a
            # `Shape` instead of the protocol dict. `Part` is imported here, not at module
            # import, so the facade never depends on the workbench; a host with no Part
            # keeps the handle the file carried, and a host that has Part but no shared
            # class is a packaging error (the same rule the boot follows).
            try:
                import Part as _part_module
            except ImportError:
                return dict(value)
            shared = getattr(_part_module, "_shared", None)
            if shared is None:
                raise RuntimeError(
                    "Part is built in but `Part._shared` was not installed"
                )
            return shared.Shape(value)
        if tag == "quantity":
            return _fc.Quantity(value["text"])
        if tag == "placement":
            # The read side of the write path below: a `PropertyPlacement` crosses the
            # doorway as `base` plus the quaternion `Q` (`x, y, z, w`), and the
            # script sees the same `FreeCAD.Placement` it reads from a native host.
            placement = getattr(_fc, "Placement", None)
            if placement is None:
                return dict(value)
            base = value["base"]
            rotation = value["rotation"]
            return placement(
                _fc.Vector(base[0], base[1], base[2]),
                _fc.Rotation(rotation[0], rotation[1], rotation[2], rotation[3]),
            )
        wrapper = _VALUE_WRAPPERS.get(tag)
        if wrapper is not None:
            return wrapper(value)
        raise TypeError(f"unknown value tag {tag!r}")
    if isinstance(value, list):
        return [_shared_json_to_py(item, document) for item in value]
    return value


def _active_shared():
    global _SHARED_ACTIVE
    if _SHARED_ACTIVE is None:
        _SHARED_ACTIVE = _SharedDocument()
    return _SHARED_ACTIVE


#: The shared document wrappers, by name. One wrapper per document is what makes
#: `FreeCAD.ActiveDocument is FreeCAD.getDocument(name)` and every `obj` stable.
_SHARED_DOCUMENTS = {}

#: The wrapper `Document()` handed out for the active document, if any.
_SHARED_ACTIVE = None

#: The view-provider properties a document object forwards to its view object when it has
#: no property of that name (`box.Visibility = False`, as upstream allows in a GUI
#: session). A real property of the same name wins.
_VIEW_PROPERTIES = (
    "Visibility",
    "Transparency",
    "ShapeColor",
    "ShapeAppearance",
    "ShapeMaterial",
    "DiffuseColor",
    "DisplayMode",
)


def _shared_active_name():
    """The active document's name, or `None` when nothing is open."""
    answer = _shared_call({"call": "document", "objects": False})
    return answer["name"] if answer else None


# The shared class each protocol handle tag reads as. A workbench's `_shared` installer
# registers its own (`"mesh"` → `Mesh._shared.Mesh`), so the facade dispatches a handle
# without naming a workbench: `"shape"` stays special because it has its own rule for a
# Part that is built in without `Part._shared`.
_VALUE_WRAPPERS = {}


def register_value_wrapper(tag, cls):
    """Register the class a ``{"$": tag}`` read is wrapped in."""
    _VALUE_WRAPPERS[tag] = cls


#: Extension-provided object surfaces, as
#: ``(extension_ids, attributes, methods, probe)``. A workbench registers these
#: instead of this facade importing the workbench.
_EXTENSION_SURFACES = []

_MISSING = object()


def register_object_extension(extension_ids, attributes=None, methods=None, *, probe=None):
    """Expose an extension's attributes and methods on the objects carrying it.

    ``extension_ids`` is the extension set to match (one id or a sequence of
    ids). An object matches when it carries any of them. A native object is
    asked through ``hasExtension``; a shared object uses ``probe(object,
    property_names)`` because its doorway does not expose extension ids, and a
    workbench knows the property its extension installs.

    ``attributes`` maps a name to ``callable(object)`` (a read-only value, such
    as ``Attacher``); ``methods`` maps a name to ``callable(object, *args)``.
    A real document property of the same name always wins, so an extension can
    never shadow a property row.
    """
    if isinstance(extension_ids, str):
        extension_ids = (extension_ids,)
    _EXTENSION_SURFACES.append(
        (
            tuple(str(extension) for extension in extension_ids),
            dict(attributes or {}),
            dict(methods or {}),
            probe,
        )
    )


def _object_has_extension(obj, extension_ids, probe, properties):
    """Whether ``obj`` carries any of ``extension_ids``."""
    if probe is not None:
        return bool(probe(obj, properties))
    # `getattr(type(...))` avoids recursing through `_SharedObject.__getattr__`,
    # which is the very method asking this question.
    checker = getattr(type(obj), "hasExtension", None)
    if checker is None:
        return False
    return any(bool(checker(obj, extension)) for extension in extension_ids)


def _object_extension(obj, name, properties):
    """The extension surface ``name`` on ``obj``, or `_MISSING`."""
    for extension_ids, attributes, methods, probe in _EXTENSION_SURFACES:
        if name not in attributes and name not in methods:
            continue
        if not _object_has_extension(obj, extension_ids, probe, properties):
            continue
        if name in attributes:
            return attributes[name](obj)
        function = methods[name]

        def bound(*args, **kwargs):
            return function(obj, *args, **kwargs)

        bound.__name__ = name
        return bound
    return _MISSING


class _SharedObject:
    """A document object over the doorway, cached per (document, name)."""

    def __init__(self, document, name):
        object.__setattr__(self, "_document", document)
        object.__setattr__(self, "_name", name)

    @property
    def Name(self):
        return object.__getattribute__(self, "_name")

    @property
    def Document(self):
        return object.__getattribute__(self, "_document")

    @property
    def Proxy(self):
        """The Python proxy `addObject(..., proxy=...)` stored, if any."""
        return self.Document._proxies.get(self.Name)

    @property
    def ViewObject(self):
        """The object's view state, as the native view provider.

        The native class answers `Object` with this wrapper (through a weak reference),
        so `obj.ViewObject.Object is obj` and `_view_style`'s store keys on the shared
        class. A host without view objects says so rather than answering a stub.
        """
        hook = getattr(_fc, "_view_object", None)
        if hook is None:
            raise RuntimeError("this host has no view objects")
        return hook(self.Document.Name, self.Name, weakref.ref(self))

    def _request(self, call, **extra):
        request = {
            "call": call,
            "document": self.Document.Name,
            "object": self.Name,
        }
        request.update(extra)
        return _shared_call(request)

    def addObject(self, other):
        """Add `other` to this group or body (FreeCAD `DocumentObject.addObject`)."""
        name = getattr(other, "Name", None)
        if name is None:
            raise TypeError("addObject expects a DocumentObject")
        self._request("groupAdd", member=name)

    def getPropertyByName(self, name):
        """The property's value, or `None` when the object has no such property."""
        try:
            return getattr(self, name)
        except AttributeError:
            return None

    def _row(self, properties=True):
        """The object's own row: label, type, state, status — and, when asked, its
        property rows (about 5 KB per object)."""
        request = {
            "call": "object",
            "document": self.Document.Name,
            "object": self.Name,
        }
        if not properties:
            request["properties"] = False
        return _shared_call(request)

    def _property_row(self, name):
        for row in self._row()["properties"]:
            if row["name"] == name:
                return row
        raise AttributeError(name)

    @property
    def Label(self):
        return self._row(properties=False)["label"]

    @property
    def TypeId(self):
        return self._row(properties=False)["type_id"]

    @property
    def State(self):
        return list(self._row(properties=False).get("state", []))

    def getStatusString(self):
        return self._row(properties=False).get("status", "")

    def isValid(self):
        """FreeCAD's `DocumentObject.isValid`: the error bit, not the shape."""
        return "Invalid" not in self.State

    @property
    def PropertiesList(self):
        return [row["name"] for row in self._row()["properties"]]

    @property
    def ExpressionEngine(self):
        """`[(name, expression)]`; no expressions are stored in this model."""
        return [(name, "") for name in self._row(properties=False).get("driven", [])]

    def getTypeOfProperty(self, name):
        return list(self._property_row(name).get("status", []))

    def getTypeIdOfProperty(self, name):
        return self._property_row(name)["type_id"]

    def getEnumerationsOfProperty(self, name):
        return list(self._property_row(name).get("choices", []))

    @property
    def InList(self):
        """The objects that reference this one (FreeCAD `InList`)."""
        return self._linked("in")

    @property
    def OutList(self):
        """The objects this one references (FreeCAD `OutList`)."""
        return self._linked("out")

    def _linked(self, direction):
        names = self._request("links")[direction]
        return [
            obj
            for obj in (self.Document.getObject(name) for name in names)
            if obj is not None
        ]

    def touch(self, prop=None):
        """Mark the object for recompute.

        `touch("")` marks it without scheduling the rebuild, as the CPython binding does;
        `touch()` and `touch("Prop")` both schedule it.
        """
        self._request("touch", no_recompute=prop == "")

    def purgeTouched(self):
        """Clear the touched/execute flags without recomputing."""
        self._request("purgeTouched")

    def addProperty(
        self,
        type_id,
        name,
        group="",
        doc="",
        attr=0,
        read_only=False,
        hidden=False,
        locked=False,
        enum_vals=None,
    ):
        status = attr
        if read_only:
            status |= 1
        if hidden:
            status |= 4
        _shared_call(
            {
                "call": "declare",
                "document": self.Document.Name,
                "object": self.Name,
                "type": type_id,
                "name": name,
                "group": group,
                "doc": doc,
                "status": status,
            }
        )
        if enum_vals is not None:
            self.__setattr__(name, list(enum_vals))
        return self

    def __getattr__(self, name):
        try:
            result = self._request("get", property=name)
        except ValueError:
            # A property the object does not have is Python's `AttributeError` —
            # `hasattr` and `getattr(obj, name, default)` depend on that. The check is
            # on the row, not the error text; a property that exists but whose read
            # failed is a real failure and is re-raised.
            rows = [row["name"] for row in self._row()["properties"]]
            if name in rows:
                raise
            # An extension's surface (`obj.Attacher`, `obj.positionBySupport()`) is
            # the workbench's, registered here by name so this facade never imports
            # `Part` (or any other workbench).
            surface = _object_extension(self, name, rows)
            if surface is not _MISSING:
                return surface
            # Upstream forwards `box.Visibility = …` to the view provider in a GUI
            # session; a real property of that name is a row and wins above.
            if name in _VIEW_PROPERTIES:
                return getattr(self.ViewObject, name)
            raise AttributeError(name) from None
        return _shared_json_to_py(result["value"], self.Document)

    def __setattr__(self, name, value):
        if name.startswith("_"):
            object.__setattr__(self, name, value)
            return
        try:
            self._request("set", property=name, value=_shared_value_to_json(value))
        except ValueError:
            # The same forwarder on the write side: a view property the document does
            # not own is the view object's. A real property is a row and its failure is
            # the document's, so it is re-raised.
            rows = [row["name"] for row in self._row()["properties"]]
            if name in rows:
                raise
            if name in _VIEW_PROPERTIES:
                setattr(self.ViewObject, name, value)
                return
            raise


class _SharedDocument:
    """A document over the doorway; `name=None` means the active document.

    One wrapper exists per document name (`__new__` returns the cached instance), and it
    caches its object wrappers, so `FreeCAD.ActiveDocument is FreeCAD.getDocument(name)`
    and `obj is doc.getObject(name)` hold. A cached wrapper is dropped as soon as the
    name is no longer in `names` (a delete, or a document reopened under the same name).
    """

    def __new__(cls, name=None):
        global _SHARED_ACTIVE
        unnamed = name is None
        if unnamed:
            if _SHARED_ACTIVE is not None:
                return _SHARED_ACTIVE
            try:
                name = _shared_active_name()
            except ValueError:
                name = None
        if name is not None:
            existing = _SHARED_DOCUMENTS.get(name)
            if existing is not None:
                if unnamed:
                    _SHARED_ACTIVE = existing
                return existing
        instance = super().__new__(cls)
        object.__setattr__(instance, "_name", name)
        object.__setattr__(instance, "_objects", {})
        object.__setattr__(instance, "_proxies", {})
        object.__setattr__(instance, "_view_proxies", {})
        object.__setattr__(instance, "_filename", "")
        if name is not None:
            _SHARED_DOCUMENTS[name] = instance
        if unnamed and name is not None:
            _SHARED_ACTIVE = instance
        return instance

    def __init__(self, name=None):
        # The wrapper is built in `__new__`; returning a cached instance re-runs this.
        pass

    @property
    def Name(self):
        name = object.__getattribute__(self, "_name")
        if name is None:
            name = _shared_active_name()
            if name is None:
                raise ValueError("no active document")
            object.__setattr__(self, "_name", name)
            _SHARED_DOCUMENTS[name] = self
            global _SHARED_ACTIVE
            _SHARED_ACTIVE = self
        return name

    @property
    def Label(self):
        return self.Name

    def _row(self):
        """The document header: name, history counts, drawable names.

        `objects: false` is the doorway's header flag (the same idea as `object`'s
        `properties: false`): a history or pane read must not render every object's
        property rows to throw them away.
        """
        return _shared_call({"call": "document", "document": self.Name, "objects": False})

    def _names(self):
        """The document's object names; the rows are only read one object at a time."""
        return _shared_call({"call": "names", "document": self.Name})["names"]

    def _object(self, name):
        objects = object.__getattribute__(self, "_objects")
        wrapper = objects.get(name)
        if wrapper is None:
            wrapper = _SharedObject(self, name)
            objects[name] = wrapper
        return wrapper

    def _forget(self, name):
        for key in ("_objects", "_proxies", "_view_proxies"):
            object.__getattribute__(self, key).pop(name, None)

    @property
    def Objects(self):
        names = self._names()
        cached = object.__getattribute__(self, "_objects")
        for stale in [name for name in cached if name not in names]:
            self._forget(stale)
        return [self._object(name) for name in names]

    def getObject(self, name):
        names = self._names()
        if name not in names:
            self._forget(name)
            return None
        return self._object(name)

    def getErrorDescription(self, obj):
        """FreeCAD's `Document.getErrorDescription`: the last failure text."""
        if isinstance(obj, _SharedObject):
            return obj._row(properties=False).get("error")
        if isinstance(obj, str):
            obj = self.getObject(obj)
            return obj._row(properties=False).get("error") if obj else None
        return None

    def getObjectsByLabel(self, label):
        return [obj for obj in self.Objects if obj.Label == label]

    @property
    def UndoCount(self):
        return int(self._row().get("undo_count", 0))

    @property
    def RedoCount(self):
        return int(self._row().get("redo_count", 0))

    @property
    def UndoNames(self):
        return list(self._row().get("undo_names", []))

    @property
    def RedoNames(self):
        return list(self._row().get("redo_names", []))

    @property
    def Modified(self):
        """Whether the document has unsaved edits (the shell's dirty guard)."""
        return bool(self._row().get("modified", False))

    def markSaved(self):
        """Adopt the current content as clean; the host owns the flag."""
        return None

    def undo(self):
        """Undo the newest transaction, answering whether one was undone."""
        self._forget_wrappers()
        return bool(self._call({"call": "undo"}).get("undone"))

    def redo(self):
        self._forget_wrappers()
        return bool(self._call({"call": "redo"}).get("redone"))

    @property
    def ActiveObject(self):
        # The browser has no selection-driven active object; upstream answers `None`.
        return None

    @property
    def FileName(self):
        return object.__getattribute__(self, "_filename")

    @FileName.setter
    def FileName(self, value):
        object.__setattr__(self, "_filename", str(value))

    def drawableObjects(self):
        return list(self._row().get("drawable", []))

    @property
    def Meta(self):
        """`Doc.Meta`: the process-local key/value record (native, when it has one)."""
        hook = getattr(_fc, "_meta_get", None)
        if hook is None:
            return {}
        return hook(self.Name)

    @Meta.setter
    def Meta(self, value):
        if not isinstance(value, dict):
            raise TypeError("Meta must be a dict")
        entries = {}
        for key, item in value.items():
            if not isinstance(key, str):
                raise TypeError("Meta must be a dict of strings")
            entries[key] = item
        hook = getattr(_fc, "_meta_set", None)
        if hook is None:
            raise RuntimeError("this host has no document meta")
        hook(self.Name, entries)

    def settings(self, namespace):
        """A namespaced, typed view over `Meta` (native, when the host has it)."""
        hook = getattr(_fc, "_document_settings", None)
        if hook is None:
            raise RuntimeError("this host has no document settings")
        return hook(self.Name, namespace)

    def addObject(
        self,
        type_id,
        name=None,
        proxy=None,
        view_proxy=None,
        attach=False,
        view_type=None,
    ):
        del attach, view_type
        # A `*Python` type needs its behaviour registered before core builds the
        # object's default properties; the proxy itself lives here, in Python.
        if proxy is not None or str(type_id).endswith("Python"):
            register = getattr(_fc, "_register_python_features", None)
            if register is not None:
                register()
        result = _shared_call(
            {
                "call": "create",
                "document": self.Name,
                "type": type_id,
                "name": name or "",
            }
        )
        created = result["name"]
        if proxy is not None:
            object.__getattribute__(self, "_proxies")[created] = proxy
        if view_proxy is not None:
            object.__getattribute__(self, "_view_proxies")[created] = view_proxy
        return self._object(created)

    def removeObject(self, name):
        _shared_call({"call": "delete", "document": self.Name, "object": name})
        # A deleted FeaturePython's proxy must not leak, and a re-created name must get
        # a fresh wrapper.
        self._forget(name)

    def recompute(self):
        """Recompute, running Python proxies between passes.

        Core cannot call a Python `execute`, so the pending queue is served here: the
        native hook owns the queue and the invalidation rules, and calls back with a
        name for each pending object. A host without the hook (the desktop's `_shared`
        is not handed out) uses the doorway's own recompute.
        """
        hook = getattr(_fc, "_recompute", None)
        if hook is None:
            result = _shared_call({"call": "recompute", "document": self.Name})
            return len(result.get("recomputed", []))
        proxies = object.__getattribute__(self, "_proxies")

        def execute(name):
            proxy = proxies.get(name)
            if proxy is None:
                return "the feature has no Python proxy to execute"
            obj = self.getObject(name)
            try:
                proxy.execute(obj)
            except Exception as error:  # noqa: BLE001 - reported to the document
                return "proxy.execute failed: %r" % (error,)
            return ""

        return hook(self.Name, execute)

    def _forget_wrappers(self):
        """Drop the cached object wrappers, keeping the proxies.

        An undo/redo/abort can add or remove objects; the next `getObject`/`Objects`
        rebuilds wrappers from the live document. A still-present FeaturePython keeps its
        proxy (only `removeObject` drops it).
        """
        object.__getattribute__(self, "_objects").clear()

    def _call(self, request):
        """One doorway call on this document."""
        request["document"] = self.Name
        return _shared_call(request)

    # The doorway groups the verbs between these calls into one undo step; the core's
    # transaction stack is the same one a native caller uses.
    def openTransaction(self, name=None):
        self._call({"call": "openTransaction", "name": name or ""})

    def commitTransaction(self):
        return bool(self._call({"call": "commitTransaction"}).get("committed"))

    def abortTransaction(self):
        self._forget_wrappers()
        return bool(self._call({"call": "abortTransaction"}).get("aborted"))


import types as _types

_shared = _types.ModuleType(__name__ + "._shared")
_shared.Document = _SharedDocument
_shared.DocumentObject = _SharedObject
sys.modules[_shared.__name__] = _shared
setattr(sys.modules[__name__], "_shared", _shared)

# A host with no native document classes (the browser's module has none after Phase 3)
# gets the shared ones; a CPython host keeps `ferrocad_py`'s.
if Document is None:
    Document = _shared.Document
if DocumentObject is None:
    DocumentObject = _shared.DocumentObject


def _use_shared_documents():
    """Hand this facade's documents to ``FreeCAD._shared``.

    The browser's document is the process registry the doorway serves, so one shared
    class answers it. The native ``ferrocad`` module's document functions return its
    own projection (read-only in the browser); a CPython host that linked
    ``ferrocad_py`` keeps its native classes and never calls this.
    """
    global Document, DocumentObject
    Document = _shared.Document
    DocumentObject = _shared.DocumentObject

    def _active():
        try:
            return _shared.Document()
        except ValueError:
            return None

    def _get(name):
        if not name:
            return None
        try:
            document = _shared.Document(name)
            document._names()
        except ValueError:
            return None
        return document

    def _list():
        document = _active()
        return {} if document is None else {document.Name: document}

    globals()["activeDocument"] = _active
    globals()["getDocument"] = _get
    globals()["listDocuments"] = _list
