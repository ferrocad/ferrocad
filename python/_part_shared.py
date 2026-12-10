"""The one ``Part`` implementation over ``Part.call``.

Both Python engines install these classes as ``Part._shared`` (the same
convention ``FreeCAD._shared`` uses for documents): CPython on the desktop and
RustPython in the browser each drive the one geometry doorway,
``Part.call(request_json) -> response_json``.

The class wraps vectors, placements and bounding boxes in the facade's
``FreeCAD.Vector``/``FreeCAD.Placement``/``FreeCAD.BoundBox`` and accepts those
objects back, so it matches the native ``Part.Shape``. The facade is imported
lazily on the first wrapped value, never at module import time, so the module
still loads before it. ``tessellate`` is the one documented exception: it
answers the display mesh as plain lists.

On the browser host this shared class is the only ``Part``: the native
``Shape``/``Surface``/``Curve`` and the ``make*`` constructors are deleted there.
The desktop's ``ferrocad_part_py`` still hands out its native ``Part.Shape``
until its typed-only methods (``ElementMap``, ``exportBrep``, ``Shape.mesh``)
are verified against a shared handle (items 9–11 of
``docs/project/tasks/python-api.md``).
"""

import json
import math
import sys

import Part

#: One turn, for the closed curve kinds that carry no explicit range.
_TAU = math.tau

#: The linear tolerance, matching ``ferrocad_curves::TOLERANCE``.
_TOLERANCE = 1e-7

__all__ = [
    "Shape",
    "AttachEngine",
    "Attacher",
    "Vertex",
    "Edge",
    "Wire",
    "Face",
    "Shell",
    "Solid",
    "CompSolid",
    "Compound",
    "Surface",
    "Curve",
    "GeometryCurve",
    "GeometrySurface",
    "Plane",
    "Cylinder",
    "Sphere",
    "Point",
    "LineSegment",
    "Circle",
    "ArcOfCircle",
    "Ellipse",
    "ArcOfEllipse",
    "BSplineCurve",
    "BSplineSurface",
    "makeBox",
    "makeCylinder",
    "makeSphere",
    "makeCone",
    "makeCompound",
    "makePolygon",
    "makeLine",
    "makeCircle",
    "makeEllipse",
    "makeLoft",
    "makeRuledSurface",
    "makeFilledFace",
    "makeShellFromWires",
    "makeFace",
    "makeShell",
    "makeSolid",
    "makeSweepSurface",
    "show",
    "read",
    "install",
]


def install(module):
    """Attach the shared class set and constructors to ``module`` (a host's ``Part``).

    The host registers this module as ``sys.modules['Part._shared']``; this sets
    ``module._shared``. A name the module already defines is left alone, so the desktop's
    native classes and constructors win while they exist (overwriting ``Surface`` there
    would make ``isinstance(face.Surface, Part.Surface)`` answer about a different class
    from the objects the native accessors return). The browser defines none, so its
    ``Part`` fills in from here and no script has to change.
    """
    module._shared = sys.modules[__name__]
    registrar = getattr(module, "_register_handle", None)
    if registrar is not None:
        registrar("shape", Shape)
    for name in (
        "Shape",
        "AttachEngine",
        "Attacher",
        "Vertex",
        "Edge",
        "Wire",
        "Face",
        "Shell",
        "Solid",
        "CompSolid",
        "Compound",
        "Surface",
        "Curve",
        "GeometryCurve",
        "GeometrySurface",
        "Plane",
        "Cylinder",
        "Sphere",
        "Point",
        "LineSegment",
        "Circle",
        "ArcOfCircle",
        "Ellipse",
        "ArcOfEllipse",
        "BSplineCurve",
        "BSplineSurface",
        "makeBox",
        "makeCylinder",
        "makeSphere",
        "makeCone",
        "makeCompound",
        "makePolygon",
        "makeLine",
        "makeCircle",
        "makeEllipse",
        "makeLoft",
        "makeRuledSurface",
        "makeFilledFace",
        "makeShellFromWires",
        "makeFace",
        "makeShell",
        "makeSolid",
        "makeSweepSurface",
        "show",
        "read",
    ):
        if not hasattr(module, name):
            setattr(module, name, globals()[name])

    # The object-level attachment surface is a Part extension, not a facade
    # feature: the registry lives in `FreeCAD`, which never imports `Part`. The
    # shared document matches the extension on the property it installs because
    # it does not expose an object's extension ids.
    facade = sys.modules.get("FreeCAD")
    if facade is None:
        try:
            import FreeCAD as facade
        except ImportError:
            facade = None
    register = getattr(facade, "register_object_extension", None)
    if register is not None:
        register(
            ("Part::AttachExtension", "Part::AttachExtensionPython"),
            attributes={"Attacher": _attacher_for},
            methods={
                "positionBySupport": _position_by_support,
                "changeAttacherType": _change_attacher_type,
            },
            probe=_attachment_present,
        )


def _call(**request):
    """Run one ``"part"`` request and return its ``result``.

    ``dispatch`` takes and returns Python values, so a build that has it pays no
    ``json.dumps``/``json.loads``; ``call`` is the text form and stays as the
    fallback for a build without ``dispatch``.
    """
    dispatch = getattr(Part, "dispatch", None)
    if dispatch is not None:
        reply = dispatch(request)
    else:
        reply = json.loads(Part.call(json.dumps(request)))
    if not reply.get("ok"):
        raise ValueError(reply.get("error", "the Part call failed"))
    return reply.get("result")


def _handle_of(value):
    """A `Shape` as its handle; anything else passes through unchanged."""
    return value._handle if isinstance(value, Shape) else value


def _handles(values):
    """A shape, or a sequence of shapes, as the handles a verb takes."""
    if isinstance(values, (Shape, dict)):
        values = [values]
    return [_handle_of(value) for value in values]


def _is_handle(value):
    """Whether ``value`` is a protocol shape handle, not a shape or a sequence."""
    return isinstance(value, dict) and value.get("$") == "shape"


#: ``shapeType`` → the topology class. Filled once the classes below exist.
_KINDS = {}


def _shape_from_handle(handle):
    """Wrap ``handle`` in the class its ``shapeType`` names (``Shape`` when absent).

    The handle carries the kind the kernel reported when it was parked, so a
    sub-shape list (`box.Faces`) wraps every element in `Face` with no extra
    doorway call. A host that predates the tag omits it and gets the base class.
    """
    return _KINDS.get(handle.get("shapeType"), Shape)._wrap(handle)


def _facade():
    """The ``FreeCAD`` module the wrapped values are built from."""
    import FreeCAD

    return FreeCAD


def show(shape, name="Shape"):
    """Add ``shape`` to the active document as a `Part::Feature` and return it.

    The browser has no native ``show``: it would have to build the shared document
    object, which only the shared classes can do. This is that one implementation, over
    the same doorway a script uses. On the desktop the native ``show`` wins, so
    ``install`` leaves this one unattached there.
    """
    document = _facade().ActiveDocument
    if document is None:
        raise RuntimeError("Part.show needs an active document")
    obj = document.addObject("Part::Feature", name)
    obj.Shape = shape
    document.recompute()
    return obj


def _read_handle(name):
    """Read one Part-supported file and return a parked shape handle (`Part.read`).

    The BREP text is read as UTF-8; STEP and IGES travel as base64 through the
    doorway's byte verbs. A host without a filesystem raises ``OSError``.
    """
    import base64

    suffix = str(name).rsplit(".", 1)[-1].lower()
    if suffix in ("brp", "brep"):
        with open(name, "rb") as handle:
            text = handle.read().decode("utf-8")
        return _call(call="loads", brep=text)["shape"]
    if suffix in ("stp", "step"):
        with open(name, "rb") as handle:
            data = base64.b64encode(handle.read()).decode("ascii")
        return _call(call="loadsStep", data=data)["shape"]
    if suffix in ("igs", "iges"):
        with open(name, "rb") as handle:
            data = base64.b64encode(handle.read()).decode("ascii")
        return _call(call="loadsIges", data=data)["shape"]
    raise ValueError(
        "Part.read supports .brp/.brep, .stp/.step and .igs/.iges, not %r" % (suffix,)
    )


def read(name):
    """Read one Part-supported file and return the shape (`Part.read`)."""
    return _shape_from_handle(_read_handle(name))


def _vector(value):
    """A ``FreeCAD.Vector`` or a 3-sequence as the protocol's ``[x, y, z]``."""
    try:
        try:
            x, y, z = value.x, value.y, value.z
        except AttributeError:
            x, y, z = value
        return [float(x), float(y), float(z)]
    except (TypeError, ValueError):
        raise TypeError(
            "expected a Vector or a 3-sequence, not %r" % (value,)
        ) from None


def _point3(x, y, z):
    """A point as three floats from a `Vector`, a 3-sequence or three numbers.

    `Part.Point(x, y, z)` and `Part.Point(vector)` are both upstream forms; the
    defaults make the bare `Part.Point()` an origin.
    """
    try:
        return (float(x.x), float(x.y), float(x.z))
    except AttributeError:
        pass
    try:
        return (float(x), float(y), float(z))
    except (TypeError, ValueError):
        pass
    try:
        first, second, third = x
        return (float(first), float(second), float(third))
    except (TypeError, ValueError):
        raise TypeError(
            "expected a point as (x, y, z) or a Vector, not %r" % (x,)
        ) from None


def _sub(a, b):
    """`a - b` for two three-component vectors."""
    return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]


def _add(a, b):
    """`a + b` for two three-component vectors."""
    return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]


def _scale(a, factor):
    """`a * factor` for a three-component vector."""
    return [a[0] * factor, a[1] * factor, a[2] * factor]


def _dot(a, b):
    """The dot product of two three-component vectors."""
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    """The cross product of two three-component vectors."""
    return [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]


def _length(a):
    """The length of a three-component vector."""
    return math.sqrt(_dot(a, a))


def _unit(a):
    """`a` normalised, refusing a zero-length vector."""
    length = _length(a)
    if length <= _TOLERANCE:
        raise ValueError("a direction cannot be zero-length")
    return _scale(a, 1.0 / length)


def _perpendicular(normal):
    """A unit vector perpendicular to the unit vector `normal`.

    Picks the coordinate axis least aligned with `normal` and removes its projection,
    so the result is stable for every normal (the frame `Part.Plane`/`Cylinder`/
    `Sphere` describe their `u = 0` direction with).
    """
    candidates = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    candidate = min(candidates, key=lambda axis: abs(_dot(axis, normal)))
    return _unit(_sub(candidate, _scale(normal, _dot(normal, candidate))))


#: The row-major component names upstream's `Base.Matrix` exposes (`A11` … `A44`).
_MATRIX_NAMES = tuple(
    "A%d%d" % (row, column) for row in range(1, 5) for column in range(1, 5)
)


def _matrix_values(matrix):
    """A 4x4 matrix as sixteen floats from a `Matrix` or a flat sequence."""
    try:
        return [float(getattr(matrix, name)) for name in _MATRIX_NAMES]
    except AttributeError:
        pass
    try:
        return [float(value) for value in matrix.A]
    except AttributeError:
        pass
    try:
        return [float(value) for value in matrix]
    except TypeError:
        raise TypeError(
            "expected a Matrix or 16 numbers, not %r" % (matrix,)
        ) from None


def _arc_through_points(p1, p2, p3):
    """The arc descriptor through three points, as the desktop solves it.

    The circumcentre is ``p1 + (|a|² (b × n) + |b|² (n × a)) / (2 |n|²)`` with
    ``a = p2 - p1``, ``b = p3 - p1`` and ``n = a × b``. The parameter range follows
    the ordering that passes through `p2`, so a clockwise triple answers a negative
    sweep rather than the complementary arc.
    """
    p1, p2, p3 = _vector(p1), _vector(p2), _vector(p3)
    a = _sub(p2, p1)
    b = _sub(p3, p1)
    normal = _cross(a, b)
    normal_length = _length(normal)
    if normal_length <= _TOLERANCE:
        raise ValueError(
            "Part.ArcOfCircle needs three non-collinear, distinct points"
        )
    offset = _scale(
        _add(
            _scale(_cross(b, normal), _dot(a, a)),
            _scale(_cross(normal, a), _dot(b, b)),
        ),
        1.0 / (2.0 * normal_length * normal_length),
    )
    center = _add(p1, offset)
    x_axis = _sub(p1, center)
    radius = _length(x_axis)
    if radius <= _TOLERANCE:
        raise ValueError("Part.ArcOfCircle needs three distinct points")
    normal_unit = _scale(normal, 1.0 / normal_length)
    x_unit = _scale(x_axis, 1.0 / radius)
    y_axis = _cross(normal_unit, x_unit)

    def angle(point):
        offset = _sub(point, center)
        return math.atan2(_dot(offset, y_axis), _dot(offset, x_unit))

    first = angle(p1)
    through = (angle(p2) - first) % _TAU
    end = (angle(p3) - first) % _TAU
    last = first + end if through < end else first + end - _TAU
    return {
        "type": "Part::GeomArcOfCircle",
        "center": center,
        "normal": normal_unit,
        "xAxis": x_unit,
        "radius": radius,
        "first": first,
        "last": last,
    }


def _placement(value):
    """A ``FreeCAD.Placement`` or the protocol dict as a placement value."""
    if isinstance(value, dict):
        if value.get("$") == "placement":
            return value
    else:
        try:
            base = _vector(value.Base)
            x, y, z, w = value.Rotation.Q
        except (AttributeError, TypeError, ValueError):
            pass
        else:
            return {
                "$": "placement",
                "base": base,
                "rotation": [float(w), float(x), float(y), float(z)],
            }
    raise TypeError(
        "expected a Placement or a {$: placement, ...} dict, not %r" % (value,)
    )


def _placement_object(value):
    """A protocol placement dict as the facade's ``FreeCAD.Placement``."""
    facade = _facade()
    w, x, y, z = value["rotation"]
    return facade.Placement(
        facade.Vector(*value["base"]), facade.Rotation(x, y, z, w)
    )


_ATTACH_CATALOGUE = None

#: Upstream `AttachExtension::EngineEnums`: the visible ``AttacherEngine`` value.
_ENGINE_DISPLAY = {
    "Attacher::AttachEngine3D": "Engine 3D",
    "Attacher::AttachEnginePlane": "Engine Plane",
    "Attacher::AttachEngineLine": "Engine Line",
    "Attacher::AttachEnginePoint": "Engine Point",
}


def _attach_catalogue():
    """The attach-engine catalogue (`attachEngines`), fetched once."""
    global _ATTACH_CATALOGUE
    if _ATTACH_CATALOGUE is None:
        _ATTACH_CATALOGUE = _call(call="attachEngines")
    return _ATTACH_CATALOGUE


def _object_name(obj):
    """A document object's ``Name``; a string passes through."""
    if isinstance(obj, str):
        return obj
    name = getattr(obj, "Name", None)
    if name is None:
        raise TypeError("expected a document object or its Name, not %r" % (obj,))
    return str(name)


def _object_document(obj):
    """The document a reference object belongs to, as its name."""
    document = getattr(obj, "Document", None)
    name = getattr(document, "Name", None) if document is not None else None
    return str(name) if name is not None else None


def _attachment_properties(obj):
    """The object's property names, or ``None`` when it has no attachment set."""
    properties = getattr(obj, "PropertiesList", None)
    if properties is None:
        return None
    names = [str(name) for name in properties]
    return names if "AttacherType" in names else None


def _attachment_present(obj, properties=None):
    """Whether ``obj`` carries ``Part::AttachExtension``'s property marker.

    The shared document does not expose an object's extension ids, so the
    registry matches the attachment surface on the property the extension
    installs; a native object would answer ``hasExtension`` directly.
    """
    if properties is None:
        properties = getattr(obj, "PropertiesList", ())
    return "AttacherType" in [str(name) for name in properties]


def _attacher_for(obj):
    """``obj.Attacher``: an ``AttachEngine`` loaded from the object's properties.

    Answers ``None`` when no engine is set (an empty ``AttacherType``), as
    upstream's extension getter does.
    """
    engine_type = str(getattr(obj, "AttacherType", "") or "")
    if not engine_type or engine_type not in _attach_catalogue()["engines"]:
        return None
    engine = AttachEngine()
    engine.readParametersFromFeature(obj)
    return engine


def _position_by_support(obj):
    """``obj.positionBySupport()``: recompute ``Placement`` in one undo step."""
    document = getattr(obj, "Document", None)
    if document is None:
        raise TypeError("expected a document object, not %r" % (obj,))
    original = obj.Placement
    engine = _attacher_for(obj)
    if engine is None:
        raise RuntimeError(
            "AttachExtension: can't positionBySupport, because no AttachEngine is set."
        )
    try:
        placement = engine.calculateAttachedPlacement(original)
    except BaseException:
        # A failed attachment leaves the previous placement in place, as upstream
        # does before it rethrows.
        try:
            obj.Placement = original
        except Exception:  # noqa: BLE001 - keep the attachment's own error
            pass
        raise
    if placement is None:
        # Deactivated: the placement is deliberately left alone.
        return False
    document.openTransaction("Attachment")
    try:
        obj.Placement = placement
    except BaseException:
        try:
            obj.Placement = original
        except Exception:  # noqa: BLE001 - keep the write's own error
            pass
        document.abortTransaction()
        raise
    document.commitTransaction()
    return True


def _change_attacher_type(obj, name):
    """``obj.changeAttacherType(name)``: switch engines, keeping ``MapMode``.

    Upstream's ``setAttacher`` only swaps the engine; the mode survives the
    switch, so a script keeps the mode it chose (``MapMode`` stays declared).
    """
    engine_type = str(name)
    if engine_type and engine_type not in _attach_catalogue()["engines"]:
        raise ValueError(
            "Object if this type is not derived from AttachEngine: %s" % engine_type
        )
    properties = _attachment_properties(obj)
    if properties is None:
        raise TypeError("Supplied object has no Part::AttachExtension")
    document = getattr(obj, "Document", None)
    if document is None:
        raise TypeError("expected a document object, not %r" % (obj,))
    if str(getattr(obj, "AttacherType", "") or "") == engine_type:
        return False
    document.openTransaction("Attachment")
    try:
        obj.AttacherType = engine_type
        if "AttacherEngine" in properties and engine_type:
            obj.AttacherEngine = _ENGINE_DISPLAY.get(
                engine_type, _ENGINE_DISPLAY["Attacher::AttachEngine3D"]
            )
        # `MapMode` is deliberately untouched: the mode is not reset.
    except BaseException:
        document.abortTransaction()
        raise
    document.commitTransaction()
    return True


class AttachEngine:
    """Upstream ``Part.AttachEngine``: an attachment engine value.

    The engine holds the mode, references, reverse flag, path parameter and
    offset; ``calculateAttachedPlacement`` asks the shared doorway for the
    placement without writing a document, and ``writeParametersToFeature``
    writes the whole set to an object in one transaction. The object-level
    extension verbs (``positionBySupport``, ``changeAttacherType`` and the
    ``Attacher`` property) live on the extension and call into this class.
    """

    def __init__(self, source=None):
        self._document = None
        if isinstance(source, AttachEngine):
            self._type = source._type
            self._mode = source._mode
            self._references = list(source._references)
            self._offset = source._offset
            self._reverse = source._reverse
            self._parameter = source._parameter
            self._document = source._document
            return
        if source is not None and not isinstance(source, str):
            raise TypeError(
                "expected an engine type name or an AttachEngine, not %r" % (source,)
            )
        engine_type = "Attacher::AttachEngine3D" if source is None else source
        if engine_type not in _attach_catalogue()["engines"]:
            raise ValueError(
                "Object if this type is not derived from AttachEngine: %s"
                % engine_type
            )
        self._type = engine_type
        self._mode = "Deactivated"
        self._references = []
        self._offset = None
        self._reverse = False
        self._parameter = 0.0

    def __repr__(self):
        return "<Attacher::AttachEngine>"

    @property
    def AttacherType(self):
        return self._type

    @property
    def Mode(self):
        return self._mode

    @Mode.setter
    def Mode(self, value):
        name = str(value)
        # Upstream accepts every entry of `eMapModeStrings`, not only the modes the
        # current engine advertises.
        if name not in _attach_catalogue()["modes"]:
            raise ValueError(
                "AttachEngine::getModeByName: mode with this name doesn't exist: %s"
                % name
            )
        self._mode = name

    @property
    def References(self):
        return list(self._references)

    @References.setter
    def References(self, value):
        references = []
        document = None
        for item in value or []:
            if isinstance(item, (list, tuple)):
                if len(item) != 2:
                    raise TypeError("a reference is a (object, subname) pair")
                obj, sub = item
            else:
                obj, sub = item, ""
            if obj is None:
                raise TypeError("a reference object cannot be None")
            references.append((obj, str(sub or "")))
            if document is None:
                document = _object_document(obj)
        self._references = references
        self._document = document

    @property
    def AttachmentOffset(self):
        if self._offset is None:
            return _facade().Placement()
        return _placement_object(self._offset)

    @AttachmentOffset.setter
    def AttachmentOffset(self, value):
        self._offset = _placement(value)

    @property
    def Reverse(self):
        return self._reverse

    @Reverse.setter
    def Reverse(self, value):
        self._reverse = bool(value)

    @property
    def Parameter(self):
        return self._parameter

    @Parameter.setter
    def Parameter(self, value):
        self._parameter = float(value)

    @property
    def CompleteModeList(self):
        return list(_attach_catalogue()["modes"])

    @property
    def CompleteRefTypeList(self):
        return list(_attach_catalogue()["refTypes"])

    @property
    def ImplementedModes(self):
        return list(_attach_catalogue()["implemented"].get(self._type, []))

    def getModeInfo(self, mode):
        """The mode's reference combinations and permanent index."""
        return _call(call="attachModeInfo", engine=self._type, mode=str(mode))

    def getRefTypeInfo(self, typeName):
        """A reference type's index, rank and downgrade name."""
        return _call(call="attachRefTypeInfo", type=str(typeName))

    def getRefTypeOfShape(self, shape):
        """The reference type a shape's topology and geometry imply."""
        return _call(
            call="attachRefTypeOfShape", shape=_handle_of(shape)
        )["refType"]

    def isFittingRefType(self, shapeType, needType):
        """Whether ``needType`` admits ``shapeType`` (upstream `isShapeOfType` > -1)."""
        shape = str(shapeType)
        need = str(needType)
        if "|" in need:
            need_base, need_flag = need.split("|", 1)
            if need_flag == "Placement" and "|" not in shape:
                return False
            need = need_base
        shape = shape.split("|", 1)[0]
        if need == "Any":
            return True

        # The exact type, then its downgrades, is a fit (rank >= 1). A downgrade of
        # the requirement found on the same chain is only a loose fit (upstream 0).
        candidate = shape
        while candidate != "Any":
            if candidate == need:
                return True
            candidate = self.getRefTypeInfo(candidate)["Downgrade"]
        need = self.getRefTypeInfo(need)["Downgrade"]
        if need == "Any":
            return False
        candidate = shape
        while candidate != "Any":
            if candidate == need:
                return True
            candidate = self.getRefTypeInfo(candidate)["Downgrade"]
        return False

    def downgradeRefType(self, typeName):
        """The next less specific reference type."""
        return self.getRefTypeInfo(typeName)["Downgrade"]

    def copy(self):
        return AttachEngine(self)

    def _document_name(self):
        if self._document:
            return self._document
        for obj, _sub in self._references:
            name = _object_document(obj)
            if name:
                self._document = name
                return name
        document = _facade().ActiveDocument
        if document is None:
            raise RuntimeError("AttachEngine needs a document")
        return document.Name

    def _references_request(self):
        return [
            {"object": _object_name(obj), "sub": str(sub or "")}
            for obj, sub in self._references
        ]

    def _offset_request(self):
        if self._offset is None:
            return {
                "$": "placement",
                "base": [0.0, 0.0, 0.0],
                "rotation": [1.0, 0.0, 0.0, 0.0],
            }
        return self._offset

    def calculateAttachedPlacement(self, placement):
        """The attachment placement for ``placement``; ``None`` means deactivated."""
        answer = _call(
            call="attachedPlacement",
            document=self._document_name(),
            engine=self._type,
            mode=self._mode,
            references=self._references_request(),
            reverse=self._reverse,
            parameter=self._parameter,
            offset=self._offset_request(),
            placement=_placement(placement),
        )["placement"]
        if answer is None:
            return None
        return _placement_object(answer)

    def suggestModes(self):
        """Upstream `suggestModes`: applicable, best-fit and reachable modes."""
        return _call(
            call="suggestAttachmentModes",
            document=self._document_name(),
            engine=self._type,
            references=self._references_request(),
        )

    def readParametersFromFeature(self, obj):
        """Load the mode, references, reverse, parameter and offset from ``obj``."""
        document = _object_document(obj) or self._document_name()
        parameters = _call(
            call="attachmentParameters",
            document=document,
            object=_object_name(obj),
        )
        self._type = parameters["engine"] or self._type
        self._mode = parameters["mode"]
        self._references = [
            (reference["object"], reference["sub"])
            for reference in parameters["references"]
        ]
        self._reverse = bool(parameters["reverse"])
        self._parameter = float(parameters["parameter"])
        self._offset = parameters["offset"]
        self._document = document
        return None

    def writeParametersToFeature(self, obj):
        """Write the engine's parameters to ``obj`` as one undoable step.

        The object's extension properties are written together, so an undo puts
        back the whole attachment state rather than a half-applied one. The
        engine itself stays read-only; only the document moves.
        """
        properties = _attachment_properties(obj)
        if properties is None:
            raise TypeError("Supplied object has no Part::AttachExtension")
        document = getattr(obj, "Document", None)
        if document is None:
            raise TypeError("expected a document object, not %r" % (obj,))
        support = [
            (_object_name(reference), (str(sub or ""),))
            for reference, sub in self._references
        ]
        document.openTransaction("Attachment")
        try:
            obj.AttacherType = self._type
            if "AttacherEngine" in properties:
                obj.AttacherEngine = _ENGINE_DISPLAY.get(
                    self._type, _ENGINE_DISPLAY["Attacher::AttachEngine3D"]
                )
            if "AttachmentSupport" in properties:
                obj.AttachmentSupport = support
            if "MapMode" in properties:
                obj.MapMode = self._mode
            if "MapReversed" in properties:
                obj.MapReversed = bool(self._reverse)
            if "MapPathParameter" in properties:
                obj.MapPathParameter = float(self._parameter)
            if "AttachmentOffset" in properties:
                obj.AttachmentOffset = self.AttachmentOffset
        except BaseException:
            document.abortTransaction()
            raise
        document.commitTransaction()
        return None


#: Upstream's extension-property name; the shared class keeps the engine name.
Attacher = AttachEngine


class Shape:
    """A B-Rep shape handle with the geometry verbs as its surface."""

    def __init__(self, handle):
        self._handle = handle
        self._mass_cache = None

    @classmethod
    def _wrap(cls, handle):
        """Wrap an existing handle without running a constructor."""
        obj = cls.__new__(cls)
        obj._handle = handle
        obj._mass_cache = None
        return obj

    @classmethod
    def _from_handle(cls, handle):
        """Wrap ``handle``; on the base class, pick the topology subclass by shapeType."""
        if cls is Shape:
            return _shape_from_handle(handle)
        return cls._wrap(handle)

    def __del__(self, _release=getattr(Part, "_release", None)):
        """Release the handle.

        The binding's integer hook is captured as a default argument when the class is
        created: a finalizer runs during interpreter teardown too, when this module's
        globals may already be cleared, and a JSON `Part.call` in that moment is both
        slow and fragile. A host without the hook keeps the handle (the registry has no
        eviction, so it lives until the process does).
        """
        handle = self.__dict__.get("_handle")
        if _release is not None and handle:
            self._handle = None
            _release(handle["id"])

    def __repr__(self):
        """Show the parked handle, without asking the kernel for anything."""
        return "<Shape id=%s>" % self._handle.get("id")

    def __eq__(self, other):
        """Two wrappers are equal when they name the same handle id."""
        if not isinstance(other, Shape):
            return NotImplemented
        return self._handle["id"] == other._handle["id"]

    def __hash__(self):
        """The handle id is the hash, matching `__eq__`."""
        return hash(self._handle["id"])

    def _mass(self):
        """The cached ``massProperties`` payload; a shape is immutable."""
        if self._mass_cache is None:
            self._mass_cache = _call(call="massProperties", shape=self._handle)
        return self._mass_cache

    def _sub_shapes(self, call):
        """The ``shapes`` of a sub-shape verb, each wrapped in a `Shape`."""
        answer = _call(call=call, shape=self._handle)
        return [_shape_from_handle(handle) for handle in answer["shapes"]]

    @property
    def Volume(self):
        """The enclosed volume (`massProperties`)."""
        return self._mass()["volume"]

    @property
    def Area(self):
        """The surface area (`massProperties`)."""
        return self._mass()["area"]

    @property
    def Length(self):
        """The total edge length (`massProperties`).

        A solid reports the length of its edges, as upstream's `Shape.Length`
        does; a face or wire reports the summed length of its boundary too.
        """
        return self._mass()["length"]

    @property
    def FirstParameter(self):
        """The lower bound of the parameter range (`parameterRange`)."""
        return self.parameterRange[0]

    @property
    def LastParameter(self):
        """The upper bound of the parameter range (`parameterRange`)."""
        return self.parameterRange[1]

    @property
    def CenterOfMass(self):
        """The centre of mass (`massProperties`) as ``FreeCAD.Vector``."""
        return _facade().Vector(*self._mass()["centerOfMass"])

    @property
    def StaticMoments(self):
        """The first moments of volume (`staticMoments`) as ``(lx, ly, lz)``.

        The kernel's own integral; when it does not report them, the
        ``CenterOfMass * Volume`` product the desktop class falls back to.
        """
        moments = _call(call="staticMoments", shape=self._handle)["staticMoments"]
        if moments is not None:
            return tuple(moments)
        center = self.CenterOfMass
        volume = self.Volume
        return (center.x * volume, center.y * volume, center.z * volume)

    @property
    def MatrixOfInertia(self):
        """The rotational inertia matrix (`inertiaMatrix`) as ``FreeCAD.Matrix``.

        A null shape, or one the kernel cannot measure, reports the null matrix.
        """
        values = _call(call="inertiaMatrix", shape=self._handle)["matrix"]
        matrix = _facade().Matrix
        return matrix(*values) if values is not None else matrix()

    @property
    def PrincipalProperties(self):
        """The principal moments, axes and gyration radii (`principalProperties`).

        Upstream's dict keys: ``SymmetryAxis``, ``SymmetryPoint``, ``Moments``,
        ``FirstAxisOfInertia``, ``SecondAxisOfInertia``, ``ThirdAxisOfInertia`` and
        ``RadiusOfGyration``. A null shape reports ``{}``.
        """
        properties = _call(call="principalProperties", shape=self._handle)[
            "principalProperties"
        ]
        if properties is None:
            return {}
        facade = _facade()
        first, second, third = [facade.Vector(*axis) for axis in properties["axes"]]
        return {
            "SymmetryAxis": properties["symmetryAxis"],
            "SymmetryPoint": properties["symmetryPoint"],
            "Moments": tuple(properties["moments"]),
            "FirstAxisOfInertia": first,
            "SecondAxisOfInertia": second,
            "ThirdAxisOfInertia": third,
            "RadiusOfGyration": tuple(properties["radiusOfGyration"]),
        }

    @property
    def Point(self):
        """A vertex's point, as ``FreeCAD.Vector`` (`vertexPoint`).

        Upstream has this on `Part.Vertex`; a shared shape is one class, so it is a
        property that names the refusal for anything that is not a vertex.
        """
        point = _call(call="vertexPoint", shape=self._handle)["point"]
        if point is None:
            raise ValueError("only a vertex has a point")
        return _facade().Vector(*point)

    @property
    def BoundBox(self):
        """The axis-aligned bounds (`boundBox`) as ``FreeCAD.BoundBox``."""
        payload = _call(call="boundBox", shape=self._handle)["boundBox"]
        facade = _facade()
        if not payload.get("valid"):
            return facade.BoundBox()
        lower, upper = payload["min"], payload["max"]
        return facade.BoundBox(
            lower[0], lower[1], lower[2], upper[0], upper[1], upper[2]
        )

    @property
    def ShapeType(self):
        """The topological kind, such as ``Solid`` (`shapeType`)."""
        return _call(call="shapeType", shape=self._handle)["shapeType"]

    @property
    def Faces(self):
        """The face sub-shapes (`faces`)."""
        return self._sub_shapes("faces")

    @property
    def Edges(self):
        """The edge sub-shapes (`edges`)."""
        return self._sub_shapes("edges")

    @property
    def Vertexes(self):
        """The vertex sub-shapes (`vertexes`)."""
        return self._sub_shapes("vertexes")

    @property
    def Solids(self):
        """The solid sub-shapes (`solids`)."""
        return self._sub_shapes("solids")

    @property
    def Shells(self):
        """The shell sub-shapes (`shells`)."""
        return self._sub_shapes("shells")

    @property
    def Wires(self):
        """The wire sub-shapes (`wires`)."""
        return self._sub_shapes("wires")

    @property
    def Compounds(self):
        """The compound sub-shapes (`subShapesOfType`)."""
        return self.subShapesOfType("Compound")

    def childShapes(self, cumOri=True, cumLoc=True):
        """The immediate sub-shapes (`childShapes`), one topology level down.

        ``cumOri``/``cumLoc`` are accepted and ignored: each child is parked as the
        kernel hands it over, with the parent's orientation and location already
        composed.
        """
        del cumOri, cumLoc
        return self._sub_shapes("childShapes")

    def getChildShapes(self, shapetype, avoidtype=""):
        """Sub-shapes of ``shapetype`` that are not nested inside ``avoidtype``.

        Upstream's ``Shape.getChildShapes(type, avoid)``: every sub-shape of the
        given kind, minus those with an ancestor of ``avoid``. Both names are
        upstream's spellings (``"Face"``, ``"Solid"``, …).
        """
        request = {
            "call": "getChildShapes",
            "shape": self._handle,
            "kind": str(shapetype),
        }
        if avoidtype:
            request["avoid"] = str(avoidtype)
        answer = _call(**request)
        return [_shape_from_handle(handle) for handle in answer["shapes"]]

    def findSubShapesWithSharedVertex(
        self,
        shape,
        needName=False,
        checkGeometry=True,
        tol=1e-7,
        atol=1e-12,
        singleResult=False,
    ):
        """Sub-shapes of ``shape``'s kind whose vertex set matches it.

        Upstream's ``Shape.findSubShapesWithSharedVertex``; ``needName`` answers
        ``(name, shape)`` pairs. This kernel compares the vertex sets (as the desktop
        class does), so ``checkGeometry`` and ``atol`` are accepted for signature
        parity.
        """
        answer = _call(
            call="findSubShapesWithSharedVertex",
            shape=self._handle,
            other=_handle_of(shape),
            needName=bool(needName),
            checkGeometry=bool(checkGeometry),
            tol=float(tol),
            atol=float(atol),
            singleResult=bool(singleResult),
        )
        shapes = [_shape_from_handle(handle) for handle in answer["shapes"]]
        if needName:
            return list(zip(answer["names"], shapes))
        return shapes

    def ancestorsOfType(self, shape, shape_type):
        """The ancestors of ``shape`` that are of ``shape_type`` (`ancestorsOfType`).

        Upstream takes a `Part` class for ``shape_type`` (``Part.Face``); a string
        (``"Face"``) and a shared class are both accepted here. Only ancestors are
        answered: a vertex has no face ancestors, and an equal or finer kind gives
        an empty list.
        """
        if isinstance(shape_type, str):
            kind = shape_type
        else:
            kind = getattr(shape_type, "__name__", None) or str(shape_type)
        answer = _call(
            call="ancestorsOfType",
            shape=self._handle,
            element=_handle_of(shape),
            kind=kind,
        )
        return [_shape_from_handle(handle) for handle in answer["shapes"]]

    @property
    def CompSolids(self):
        """The compound-solid sub-shapes (`subShapesOfType`)."""
        return self.subShapesOfType("CompSolid")

    @property
    def SubShapes(self):
        """Every sub-shape, coarsest first (`SubShapes`).

        Upstream's property walks the whole topology in one kernel pass; this
        composes the per-kind reads in the same order, so the *set* is upstream's
        and the order is the kernel's within each kind.
        """
        return (
            self.Compounds
            + self.CompSolids
            + self.Solids
            + self.Shells
            + self.Wires
            + self.Faces
            + self.Edges
            + self.Vertexes
        )

    def countElement(self, kind):
        """How many sub-elements of ``kind`` the shape has (`countElement`).

        ``kind`` is the element prefix upstream takes: the six positional kinds
        (`Solid`, `Shell`, `Wire`, `Face`, `Edge`, `Vertex`) or the two container
        kinds (`Compound`, `CompSolid`).
        """
        if kind in ("Compound", "CompSolid"):
            return len(self.subShapesOfType(kind))
        if kind not in ("Solid", "Shell", "Wire", "Face", "Edge", "Vertex"):
            raise ValueError(
                "unknown element kind %r; expected Compound, CompSolid, Solid, "
                "Shell, Wire, Face, Edge or Vertex" % (kind,)
            )
        return len(_call(call="shapesByName", shape=self._handle, kind=kind)["shapes"])

    def getElement(self, name, silent=False):
        """The sub-shape named ``name``, such as ``Face1`` (`getElement`).

        Upstream's ``silent`` asks for ``None`` instead of an exception when the
        name does not exist. The result is the same wrapper the sub-shape lists
        hand out, so it is a `Part.Face`/`Part.Edge`/… by its ``shapeType``.
        """
        answer = _call(
            call="getElement",
            shape=self._handle,
            name=name,
            silent=bool(silent),
        )
        handle = answer.get("shape")
        return None if handle is None else _shape_from_handle(handle)

    def shapesByName(self, kind):
        """Every sub-element of ``kind``, as ``{name: shape}`` (`shapesByName`).

        ``kind`` is the element prefix (``Face``, ``Edge``, ``Vertex``, ``Solid``,
        ``Shell`` or ``Wire``). The names are the kernel's own, so
        ``shapesByName("Face")["Face1"]`` is what ``getElement("Face1")`` answers.

        This enumerates; it is **not** upstream's `mapShapes(generated, modified,
        op)`, which builds an element map from relation pairs and is not
        implemented over the doorway.
        """
        answer = _call(call="shapesByName", shape=self._handle, kind=kind)
        return {
            name: _shape_from_handle(handle)
            for name, handle in answer["shapes"].items()
        }

    def findSubShape(self, shape):
        """The ``(kind, index)`` an element of this shape has (`findSubShape`).

        Walks the six positional kinds in upstream's order (``Vertex``, ``Edge``,
        ``Wire``, ``Face``, ``Shell``, ``Solid``) and answers the first element
        ``shape`` is the same as, with a 1-based index, or ``(None, 0)`` when it is
        not a sub-shape of this one. A list or tuple answers one tuple per element.
        """
        if isinstance(shape, (list, tuple)):
            return [self.findSubShape(element) for element in shape]
        for kind in ("Vertex", "Edge", "Wire", "Face", "Shell", "Solid"):
            elements = self.shapesByName(kind)
            # Names are the kind's prefix plus a 1-based ordinal, so the suffix
            # sorts numerically (`Face2` before `Face10`).
            ordered = sorted(elements, key=lambda name: int(name[len(kind):]))
            for name in ordered:
                if elements[name].isSame(shape):
                    return (kind, int(name[len(kind):]))
        return (None, 0)

    def getElementHistory(self, name):
        """The mapped-name history behind ``name`` (`getElementHistory`).

        Upstream's ``(tag, original, [intermediate names])``, or ``None`` when the
        shape carries no operation history for that name. A primitive has only its
        intrinsic positional names, which upstream reports as no history. The
        doorway parks a bare shape, not the operation that made it, so a boolean
        result answers ``None`` here too.
        """
        history = _call(
            call="getElementHistory", shape=self._handle, name=name
        ).get("history")
        if history is None:
            return None
        return (history["tag"], history["original"], list(history["intermediates"]))

    def mapSubElement(self, shape, op=None):
        """Accept upstream's element-map builder (`mapSubElement`) as a no-op.

        Element names are positional until the topological-naming design lands, so
        this changes nothing and returns ``self``; the desktop native class is a
        no-op too. ``mapShapes`` is deliberately absent, since a silent no-op there
        would hand out wrong names.
        """
        del shape, op
        return self

    @property
    def Surface(self):
        """The backing surface (`surface`), wrapped in `Surface`, or ``None``."""
        payload = _call(call="surface", shape=self._handle)["surface"]
        return None if payload is None else Surface(self, payload)

    @property
    def Curve(self):
        """The analytic curve (`curve`), wrapped in `Curve`, or ``None``."""
        try:
            payload = _call(call="curve", shape=self._handle)["curve"]
        except ValueError:
            # The verb refuses a shape with no analytic curve; that is `None` here.
            return None
        return Curve(self, payload)

    @property
    def Placement(self):
        """The recorded placement (`placement`) as ``FreeCAD.Placement``."""
        payload = _call(call="placement", shape=self._handle)["placement"]
        facade = _facade()
        # The binding takes real values, not sequences: a `Vector` and a `Rotation`
        # built from the protocol's `[w, x, y, z]` in upstream's `(x, y, z, w)` order.
        w, x, y, z = payload["rotation"]
        return facade.Placement(
            facade.Vector(*payload["base"]), facade.Rotation(x, y, z, w)
        )

    @Placement.setter
    def Placement(self, value):
        """Place the shape (`setPlacement`); the answer's handle replaces this one."""
        self._handle = _call(
            call="setPlacement", shape=self._handle, placement=_placement(value)
        )["shape"]

    def isValid(self):
        """Whether the kernel's validity checks pass (`isValid`)."""
        return _call(call="isValid", shape=self._handle)["valid"]

    def isNull(self):
        """Whether the handle is null (`isNull`)."""
        return _call(call="isNull", shape=self._handle)["null"]

    def isInfinite(self):
        """Whether the shape's expansion is infinite (`isInfinite`)."""
        return _call(call="isInfinite", shape=self._handle)["infinite"]

    def nullify(self):
        """Destroy the reference to the shape in place (`nullify`)."""
        self._handle = _call(call="nullify", shape=self._handle)["shape"]
        self._mass_cache = None

    def findPlane(self, tol=-1.0):
        """The plane this shape lies in, or ``None`` (`findPlane`)."""
        answer = _call(call="findPlane", shape=self._handle, tol=float(tol))
        plane = answer.get("plane")
        if not plane:
            return None
        return Plane(tuple(plane["origin"]), tuple(plane["normal"]))

    def isCoplanar(self, shape, tol=-1.0):
        """Whether this shape and ``shape`` lie in one plane (`isCoplanar`)."""
        return _call(
            call="isCoplanar", shape=self._handle, other=_handle_of(shape), tol=float(tol)
        )["coplanar"]

    def cut(self, tool):
        """Remove ``tool`` from this shape (`cut`)."""
        return _shape_from_handle(
            _call(call="cut", shape=self._handle, tool=_handle_of(tool))["shape"]
        )

    def fuse(self, tool):
        """Union this shape with ``tool`` (`fuse`)."""
        return _shape_from_handle(
            _call(call="fuse", shape=self._handle, tool=_handle_of(tool))["shape"]
        )

    def common(self, tool):
        """The intersection with ``tool`` (`common`)."""
        return _shape_from_handle(
            _call(call="common", shape=self._handle, tool=_handle_of(tool))["shape"]
        )

    def generalFuse(self, shapes, fuzzy_value=0.0):
        """Fuse this shape and ``shapes`` in one operation (`generalFuse`).

        Answers upstream's `(result, map)`: the fused shape and, for each input
        (this shape first), the pieces it was split into.
        """
        inputs = [self]
        if isinstance(shapes, (Shape, dict)):
            inputs.append(shapes)
        else:
            inputs.extend(shapes)
        answer = _call(
            call="generalFuse",
            shapes=_handles(inputs),
            tolerance=float(fuzzy_value),
        )
        splits = [
            [_shape_from_handle(handle) for handle in pieces]
            for pieces in answer["images"]
        ]
        return (_shape_from_handle(answer["shape"]), splits)

    def multiFuse(self, tools, glue=False, tol=0.0):
        """Union this shape with many at once (`multiFuse`).

        Upstream's `glue` hint is accepted and ignored: the kernel fuses the same
        set either way. Answers one shape holding the fused result (a compound
        when the inputs do not touch).
        """
        del glue
        inputs = [self]
        if isinstance(tools, (Shape, dict)):
            inputs.append(tools)
        else:
            inputs.extend(tools)
        answer = _call(call="generalFuse", shapes=_handles(inputs), tolerance=float(tol))
        return _shape_from_handle(answer["shape"])

    def removeShape(self, subshape):
        """A copy with every sub-shape removed (`removeShape`).

        ``subshape`` is a shape or a sequence of shapes, as upstream's
        `getPyShapes` accepts both; each removal is a name-preserving edit, so
        the copies chain.
        """
        if isinstance(subshape, (Shape, dict)):
            removals = [subshape]
        else:
            removals = list(subshape)
        handle = self._handle
        for sub in removals:
            handle = _call(
                call="removeShape", shape=handle, subshape=_handle_of(sub)
            )["shape"]
        return _shape_from_handle(handle)

    def replaceShape(self, replacements):
        """A copy with each ``(old, new)`` pair replaced (`replaceShape`).

        ``replacements`` is upstream's sequence of pairs; a single pair is
        accepted too. The copies chain, so a pair that is not part of the
        current result is refused by the doorway rather than aliasing a stale
        handle.
        """
        pairs = list(replacements)
        if len(pairs) == 2 and all(isinstance(item, (Shape, dict)) for item in pairs):
            pairs = [pairs]
        handle = self._handle
        for pair in pairs:
            old, new = pair
            handle = _call(
                call="replaceShape",
                shape=handle,
                old=_handle_of(old),
                newshape=_handle_of(new),
            )["shape"]
        return _shape_from_handle(handle)

    def removeInternalWires(self, minimalArea=0.0):
        """Drop holes smaller than ``minimalArea`` **in place**, answering whether
        the kernel removed one (`removeInternalWires`).

        Upstream mutates the shape and returns the verdict; so does this, which is
        why the new handle replaces this wrapper's own. The measured mass cache is
        dropped, since the area changes.
        """
        answer = _call(
            call="removeInternalWires", shape=self._handle, minimumArea=float(minimalArea)
        )
        self._handle = answer["shape"]
        self._mass_cache = None
        return answer["removed"]

    def defeaturing(self, faces):
        """Remove ``faces`` and let their neighbours grow to close the gap
        (`defeaturing`).

        Answers a new shape; the source is never edited.
        """
        return _shape_from_handle(
            _call(
                call="defeaturing", shape=self._handle, faces=_handles(faces)
            )["shape"]
        )

    def makeFillet(self, *args):
        """Round edges (`makeFillet`), at one radius or a variable one.

        `(radius, edges)` rounds every edge at `radius`;
        `(radius1, radius2, edges)` runs the radius from `radius1` to `radius2`
        along each edge, as upstream's variable form does.
        """
        if len(args) == 2:
            radius, edges = args
            request = {
                "call": "makeFillet",
                "shape": self._handle,
                "radius": radius,
                "edges": _handles(edges),
            }
        elif len(args) == 3:
            start, end, edges = args
            request = {
                "call": "makeFillet",
                "shape": self._handle,
                "radius": start,
                "radius2": end,
                "edges": _handles(edges),
            }
        else:
            raise TypeError(
                "makeFillet takes (radius, edges) or (radius1, radius2, edges)"
            )
        return _shape_from_handle(_call(**request)["shape"])

    def makeChamfer(self, *args):
        """Bevel edges (`makeChamfer`), symmetrically or with two distances."""
        if len(args) == 2:
            distance, edges = args
            request = {
                "call": "makeChamfer",
                "shape": self._handle,
                "distance": distance,
                "edges": _handles(edges),
            }
        elif len(args) == 3:
            first, second, edges = args
            request = {
                "call": "makeChamfer",
                "shape": self._handle,
                "distance": first,
                "distance2": second,
                "edges": _handles(edges),
            }
        else:
            raise TypeError(
                "makeChamfer takes (distance, edges) or (distance1, distance2, edges)"
            )
        return _shape_from_handle(_call(**request)["shape"])

    def translate(self, vector):
        """Move by ``vector`` (`translate`); answers a new shape."""
        return _shape_from_handle(
            _call(
                call="translate", shape=self._handle, vector=_vector(vector)
            )["shape"]
        )

    def translated(self, vector):
        """A copy moved by ``vector`` (`translate`), leaving this shape alone."""
        return self.translate(vector)

    def rotate(self, center, axis, angle):
        """Rotate ``angle`` degrees about ``axis`` through ``center`` (`rotate`).

        Upstream's order (`Shape.rotate(base, dir, degree)`), the same one both
        native classes take.
        """
        request = {
            "call": "rotate",
            "shape": self._handle,
            "axis": _vector(axis),
            "angle": angle,
            "center": _vector(center),
        }
        return _shape_from_handle(_call(**request)["shape"])

    def rotated(self, center, axis, angle):
        """A copy rotated about the axis (`rotate`), leaving this shape alone.

        Upstream's non-mutating name; it shares the one implementation with
        `rotate`.
        """
        return self.rotate(center, axis, angle)

    def transformGeometry(self, matrix, copy=False):
        """Apply a 4x4 matrix to the geometry (`transformGeometry`).

        Unlike `Placement`/`translate`/`rotate`, this is a `gp_GTrsf`, so it can
        express a non-uniform scale or shear (a circle becomes an ellipse).
        `matrix` is a ``FreeCAD.Matrix`` or a flat 16-number sequence, row-major
        with the translation in slots 3, 7 and 11. `copy` is accepted for signature
        compatibility; the source is never modified.
        """
        del copy
        return _shape_from_handle(
            _call(
                call="generalTransform",
                shape=self._handle,
                matrix=_matrix_values(matrix),
            )["shape"]
        )

    def transformed(self, matrix, copy=False):
        """A copy transformed by ``matrix`` (`transformed`).

        The same `generalTransform` verb as `transformGeometry`. Upstream's
        `transformed` takes a placement-like `Base.Matrix` and refuses a
        non-uniform scale; this accepts one rather than refusing it.
        """
        return self.transformGeometry(matrix, copy=copy)

    def transformShape(self, matrix, copy=False, checkScale=False):
        """Transform the shape by ``matrix`` (`transformShape`).

        Upstream mutates in place unless ``copy`` is true, and answers the shape
        (this wrapper when it mutated). The same `generalTransform` verb backs it
        as `transformed`; ``checkScale`` is accepted and ignored because this
        kernel applies the scale rather than refusing a non-uniform one.
        """
        del checkScale
        handle = _call(
            call="generalTransform",
            shape=self._handle,
            matrix=_matrix_values(matrix),
        )["shape"]
        if copy:
            return _shape_from_handle(handle)
        self._handle = handle
        self._mass_cache = None
        return self

    def tessellate(self, tolerance=0.5, angular=None):
        """Mesh the shape (`tessellate`) as ``(positions, facets)``.

        ``angular`` is the angular deflection in radians; the seam's default applies
        when it is absent (the one-argument form, upstream's). The display mesh stays
        plain lists: wrapping a large point set in ``FreeCAD.Vector`` objects would
        cost more than it is worth.
        """
        request = {"call": "tessellate", "shape": self._handle, "tolerance": tolerance}
        if angular is not None:
            request["angular"] = angular
        answer = _call(**request)
        return answer["positions"], answer["facets"]

    def mesh(self, deflection=0.1, angular=None, binary=False):
        """The display mesh, with per-primitive ids (native ``Shape.mesh``).

        ``binary=True`` asks the host's typed hook: one handle lookup and the arrays
        as ``bytes``, sharing the document property's tessellation memo, which is what
        the display path needs. The doorway's text form is the fallback and carries
        ``positions``/``normals``/``facets`` instead of the packed arrays. Asking for
        ``binary`` on a host without the hook is an error rather than a silent change
        of shape.
        """
        hook = getattr(Part, "_mesh_binary", None)
        if binary:
            if hook is None:
                raise RuntimeError("this host has no binary mesh; pass binary=False")
            if angular is None:
                return hook(self, deflection)
            return hook(self, deflection, angular)
        return _call(call="tessellate", shape=self._handle, tolerance=deflection)

    def isClosed(self):
        """Whether the shape is closed (`isClosed`)."""
        return _call(call="isClosed", shape=self._handle)["closed"]

    def isSame(self, other):
        """Whether ``other`` shares a kernel shape and location (`isSame`)."""
        return _call(
            call="isSame", shape=self._handle, other=_handle_of(other)
        )["same"]

    def isEqual(self, other):
        """Whether ``other`` is equal, orientation included (`isEqual`)."""
        return _call(
            call="isEqual", shape=self._handle, other=_handle_of(other)
        )["equal"]

    def hashCode(self, upper=0):
        """The kernel's hash of this shape (`hashCode`).

        `IsSame` shapes hash alike, which is the property upstream promises. The
        ``upper`` bound is accepted and ignored: upstream's binding parses it and
        then returns the hasher's value unchanged.
        """
        del upper
        return _call(call="hashCode", shape=self._handle)["hash"]

    def isInside(self, point, tolerance=0.0):
        """Whether ``point`` lies inside (`isInside`)."""
        return _call(
            call="isInside",
            shape=self._handle,
            point=_vector(point),
            tolerance=tolerance,
        )["inside"]

    def distToShape(self, other):
        """The shortest distance (`distToShape`); the points are vectors."""
        answer = _call(
            call="distToShape", shape=self._handle, other=_handle_of(other)
        )
        facade = _facade()
        return {
            "distance": answer["distance"],
            "first": facade.Vector(*answer["first"]),
            "second": facade.Vector(*answer["second"]),
        }

    def proximity(self, shape, tolerance=0.0):
        """The face indexes within ``tolerance`` (`proximity`).

        Upstream's `(indexes1, indexes2)`: the 1-based faces of this shape and of
        ``shape`` that lie within the tolerance. A non-positive tolerance uses the
        kernel's confusion (1e-7).
        """
        answer = _call(
            call="proximity",
            shape=self._handle,
            other=_handle_of(shape),
            tolerance=float(tolerance),
        )
        return answer["first"], answer["second"]

    def optimalBoundingBox(self):
        """The tighter oriented bounds (`optimalBoundBox`) as ``FreeCAD.BoundBox``."""
        payload = _call(call="optimalBoundBox", shape=self._handle)["boundBox"]
        facade = _facade()
        if not payload.get("valid"):
            return facade.BoundBox()
        lower, upper = payload["min"], payload["max"]
        return facade.BoundBox(
            lower[0], lower[1], lower[2], upper[0], upper[1], upper[2]
        )

    def slice(self, direction, distance):
        """Where the shape meets a plane (`slice`), as `Shape` wires."""
        answer = _call(
            call="slice",
            shape=self._handle,
            direction=_vector(direction),
            distance=distance,
        )
        return [_shape_from_handle(handle) for handle in answer["shapes"]]

    def slices(self, direction, distances):
        """The cross-sections at ``distances`` along ``direction`` (`slices`).

        Upstream makes one section per distance and answers them as one shape; here
        each `slice` answers its wires, which are parked together as one compound.
        """
        wires = []
        for distance in distances:
            wires.extend(self.slice(direction, distance))
        return _shape_from_handle(
            _call(call="makeCompound", shapes=_handles(wires))["shape"]
        )

    def section(self, other):
        """The common section with ``other`` (`section`)."""
        return _shape_from_handle(
            _call(call="section", shape=self._handle, other=_handle_of(other))[
                "shape"
            ]
        )

    def project(self, tools):
        """Project onto ``tools`` (`project`)."""
        return _shape_from_handle(
            _call(call="project", shape=self._handle, tools=_handles(tools))[
                "shape"
            ]
        )

    def makeParallelProjection(self, tool, direction):
        """Project ``tool`` onto this shape along ``direction``
        (`makeParallelProjection`).

        This shape is the projection target, as upstream's
        ``shape.makeParallelProjection(tool, direction)`` has it.
        """
        return _shape_from_handle(
            _call(
                call="makeParallelProjection",
                shape=self._handle,
                tool=_handle_of(tool),
                direction=_vector(direction),
            )["shape"]
        )

    def makePerspectiveProjection(self, tool, focus):
        """Project ``tool`` onto this shape from ``focus``
        (`makePerspectiveProjection`).

        This shape is the target and ``focus`` is the viewpoint the projection
        radiates from.
        """
        return _shape_from_handle(
            _call(
                call="makePerspectiveProjection",
                shape=self._handle,
                tool=_handle_of(tool),
                focus=_vector(focus),
            )["shape"]
        )

    def generalTransform(self, matrix):
        """Apply ``matrix`` (`generalTransform`)."""
        return _shape_from_handle(
            _call(
                call="generalTransform", shape=self._handle, matrix=matrix
            )["shape"]
        )

    def copy(self):
        """A copy of the shape (`copyShape`)."""
        return _shape_from_handle(_call(call="copyShape", shape=self._handle)["shape"])

    def clearCache(self):
        """Drop the measured-mass cache and answer this shape (`clearCache`).

        Upstream clears the kernel's sub-shape cache and returns the shape. Here
        the only cache the wrapper keeps is the measured mass payload, so a later
        `Volume`/`Area` asks the kernel again.
        """
        self._mass_cache = None
        return self

    def dumps(self):
        """The shape as OCCT BREP text (`dumps`)."""
        return _call(call="dumps", shape=self._handle)["brep"]

    def loads(self, brep):
        """Replace this shape with one read from BREP text (`loads`).

        Upstream mutates in place and answers ``None``. A text the kernel cannot
        read raises, and this wrapper keeps the shape it had.
        """
        self._handle = _call(call="loads", brep=brep)["shape"]
        self._mass_cache = None

    def exportBrepToString(self):
        """The shape as BREP text (`exportBrepToString`); upstream aliases `dumps`."""
        return self.dumps()

    def importBrepFromString(self, brep, displayProgressBar=True):
        """Replace this shape from BREP text (`importBrepFromString`).

        ``displayProgressBar`` is accepted and ignored: the doorway has no
        progress bar, and upstream's one-argument form is the common one.
        """
        del displayProgressBar
        self.loads(brep)

    def exportBrep(self, filename):
        """Write the shape as BREP text to a path or a stream (`exportBrep`).

        A host without a filesystem raises ``OSError`` and points at
        ``exportBrepToString``; a stream is written in binary or text.
        """
        data = self.dumps().encode("utf-8")
        stream = getattr(filename, "write", None)
        if stream is not None:
            try:
                stream(data)
            except TypeError:
                stream(data.decode("utf-8"))
            return
        try:
            with open(filename, "wb") as handle:
                handle.write(data)
        except OSError as error:
            raise OSError(
                "Part.Shape.exportBrep needs a filesystem path; this host has none. "
                "Use exportBrepToString() instead."
            ) from error

    def importBrep(self, filename):
        """Read BREP text from a path or a stream into this shape (`importBrep`)."""
        reader = getattr(filename, "read", None)
        if reader is not None:
            data = reader()
        else:
            with open(filename, "rb") as handle:
                data = handle.read()
        if isinstance(data, (bytes, bytearray)):
            data = bytes(data).decode("utf-8")
        self.loads(data)

    def exportStl(self, filename, deflection=0.01):
        """Write the shape as a binary STL file (`exportStl`).

        The mesh is built by the kernel and encoded by the same helper the desktop's
        native `exportStl` uses; a host without a filesystem raises ``OSError``.
        """
        import base64

        data = base64.b64decode(
            _call(
                call="dumpsStl", shape=self._handle, deflection=float(deflection)
            )["data"]
        )
        stream = getattr(filename, "write", None)
        if stream is not None:
            stream(data)
            return
        try:
            with open(filename, "wb") as handle:
                handle.write(data)
        except OSError as error:
            raise OSError(
                "Part.Shape.exportStl needs a filesystem path; this host has none. "
                "Use dumpsStl / tessellate() instead."
            ) from error

    def dumpToString(self):
        """The kernel's detailed `BRepTools` dump of the shape (`dumpToString`)."""
        return _call(call="dumpToString", shape=self._handle)["text"]

    def exportBinary(self, filename):
        """Write the shape in the kernel's binary BREP format (`exportBinary`).

        The file is a path or a writable stream; a host without a filesystem raises
        ``OSError`` and points at the `dumpsBinary` verb.
        """
        import base64

        data = base64.b64decode(_call(call="dumpsBinary", shape=self._handle)["data"])
        stream = getattr(filename, "write", None)
        if stream is not None:
            stream(data)
            return
        try:
            with open(filename, "wb") as handle:
                handle.write(data)
        except OSError as error:
            raise OSError(
                "Part.Shape.exportBinary needs a filesystem path; this host has none. "
                "Use the `dumpsBinary` verb instead."
            ) from error

    def importBinary(self, filename):
        """Read the kernel's binary BREP format into this shape (`importBinary`)."""
        import base64

        reader = getattr(filename, "read", None)
        if reader is not None:
            data = reader()
        else:
            with open(filename, "rb") as handle:
                data = handle.read()
        if isinstance(data, str):
            data = data.encode("utf-8")
        self._handle = _call(
            call="loadsBinary", data=base64.b64encode(bytes(data)).decode("ascii")
        )["shape"]
        self._mass_cache = None

    def exportStep(self, filename):
        """Write the shape as a STEP file (`exportStep`)."""
        import base64

        data = base64.b64decode(_call(call="dumpsStep", shape=self._handle)["data"])
        stream = getattr(filename, "write", None)
        if stream is not None:
            stream(data)
            return
        try:
            with open(filename, "wb") as handle:
                handle.write(data)
        except OSError as error:
            raise OSError(
                "Part.Shape.exportStep needs a filesystem path; this host has none. "
                "Use the `dumpsStep` verb instead."
            ) from error

    def exportIges(self, filename):
        """Write the shape as an IGES file (`exportIges`).

        The wasm kernel does not carry `TKDEIGES`, so this raises there rather than
        producing an empty file.
        """
        import base64

        data = base64.b64decode(_call(call="dumpsIges", shape=self._handle)["data"])
        stream = getattr(filename, "write", None)
        if stream is not None:
            stream(data)
            return
        try:
            with open(filename, "wb") as handle:
                handle.write(data)
        except OSError as error:
            raise OSError(
                "Part.Shape.exportIges needs a filesystem path; this host has none. "
                "Use the `dumpsIges` verb instead."
            ) from error

    def makeEvolved(
        self,
        Profile,
        Join=0,
        AxeProf=True,
        Solid=False,
        ProfOnSpine=False,
        Tolerance=1e-7,
    ):
        """Sweep ``Profile`` along this shape (`makeEvolved`).

        `Join` is upstream's `GeomAbs_JoinType` index (0 arc, 1 tangent, 2
        intersection); `AxeProf`/`Solid`/`ProfOnSpine` keep their upstream meaning.
        """
        return _shape_from_handle(
            _call(
                call="makeEvolved",
                shape=self._handle,
                profile=_handle_of(Profile),
                join=int(Join),
                axeProf=bool(AxeProf),
                solid=bool(Solid),
                profOnSpine=bool(ProfOnSpine),
                tolerance=float(Tolerance),
            )["shape"]
        )

    def reflectLines(
        self,
        ViewDir,
        ViewPos=None,
        UpDir=None,
        EdgeType="OutLine",
        Visible=True,
        OnShape=False,
    ):
        """The outline lines seen from a view (`reflectLines`).

        Desktop only: the wasm kernel carries no `TKHLR`, so this raises there.
        """
        request = {
            "call": "reflectLines",
            "shape": self._handle,
            "viewDir": _vector(ViewDir),
            "edgeType": str(EdgeType),
            "visible": bool(Visible),
            "onShape": bool(OnShape),
        }
        if ViewPos is not None:
            request["viewPos"] = _vector(ViewPos)
        if UpDir is not None:
            request["upDir"] = _vector(UpDir)
        return _shape_from_handle(_call(**request)["shape"])

    def read(self, filename):
        """Read a BREP/STEP/IGES file into this shape (`Shape.read`)."""
        self._handle = _read_handle(filename)
        self._mass_cache = None

    def cleaned(self):
        """Unify redundant edges (`clean`)."""
        return _shape_from_handle(_call(call="clean", shape=self._handle)["shape"])

    def removeSplitter(self):
        """Remove splitter edges (`refine`)."""
        return _shape_from_handle(_call(call="refine", shape=self._handle)["shape"])

    def reversed(self):
        """The same geometry, reversed (`reversed`)."""
        return _shape_from_handle(_call(call="reversed", shape=self._handle)["shape"])

    def reverse(self):
        """Reverse this shape's orientation in place (`reverse`).

        Upstream mutates the shape and answers ``None``; the new handle replaces
        this wrapper's own, and the measured mass is dropped because orientation
        takes part in how the kernel accumulates it.
        """
        self._handle = _call(call="reversed", shape=self._handle)["shape"]
        self._mass_cache = None

    def withOrientation(self, orientation):
        """The same geometry with ``orientation`` (`withOrientation`)."""
        return _shape_from_handle(
            _call(
                call="withOrientation",
                shape=self._handle,
                orientation=orientation,
            )["shape"]
        )

    def complement(self):
        """The complement of the shape (`complement`)."""
        return _shape_from_handle(_call(call="complement", shape=self._handle)["shape"])

    def valueAt(self, parameter):
        """The point at ``parameter`` (`valueAt`) as ``FreeCAD.Vector``."""
        point = _call(
            call="valueAt", shape=self._handle, parameter=parameter
        )["point"]
        return _facade().Vector(*point)

    def tangentAt(self, parameter):
        """The unit tangent at ``parameter`` (`tangent`) as ``FreeCAD.Vector``."""
        tangent = _call(
            call="tangent", shape=self._handle, parameter=parameter
        )["tangent"]
        return _facade().Vector(*tangent)

    @property
    def parameterRange(self):
        """The parameter range (`parameterRange`)."""
        return _call(call="parameterRange", shape=self._handle)["range"]

    def getTolerance(self):
        """The geometric tolerance (`getTolerance`)."""
        return _call(call="getTolerance", shape=self._handle)["tolerance"]

    def globalTolerance(self, mode=0):
        """The average (0), maximum (>0) or minimum (<0) tolerance (`globalTolerance`)."""
        return _call(
            call="globalTolerance", shape=self._handle, mode=int(mode)
        )["tolerance"]

    def inTolerance(self, minimum, maximum):
        """The sub-shapes whose tolerance lies in the band (`toleranceIn`)."""
        return [
            _shape_from_handle(handle)
            for handle in _call(
                call="toleranceIn",
                shape=self._handle,
                minimum=float(minimum),
                maximum=float(maximum),
            )["shapes"]
        ]

    def overTolerance(self, value):
        """The sub-shapes whose tolerance exceeds `value` (`toleranceOver`)."""
        return [
            _shape_from_handle(handle)
            for handle in _call(
                call="toleranceOver", shape=self._handle, value=float(value)
            )["shapes"]
        ]

    def check(self, runBopCheck=False):
        """Raise ``ValueError`` when the shape fails its validity check (`check`).

        Upstream answers ``None`` for a valid shape and raises for a broken one;
        ``runBopCheck`` selects its optional BOP check, which the seam's
        `isValid` does not run, so it is accepted and ignored.
        """
        del runBopCheck
        if not self.isValid():
            raise ValueError("the shape is not valid")

    def fix(self, working_precision, minimum_precision=0.0, maximum_precision=0.0):
        """Repair the shape (`fix`), answering whether the result is valid.

        Upstream takes the three precisions; the last two default to ``0`` here as
        they do on the desktop binding. The fixer may rebuild sub-shapes, so the
        answer replaces this wrapper's handle.
        """
        answer = _call(
            call="fix",
            shape=self._handle,
            tolerance=float(working_precision),
            mintol=float(minimum_precision),
            maxtol=float(maximum_precision),
        )
        self._handle = answer["shape"]
        self._mass_cache = None
        return answer["valid"]

    def fixTolerance(self, value, ShapeType="Shape"):
        """Force the selected sub-shapes' tolerances to ``value`` (`fixTolerance`).

        Copy-on-write: the kernel change lands on a copy that replaces this
        wrapper's handle, so another handle to the same shape keeps its tolerances.
        Upstream mutates the shared shape in place instead, which would reach a
        document property through any handle to it; that is why this stays a read
        here. ``ShapeType`` selects the sub-shapes (`Shape` covers vertices, edges
        and faces).
        """
        self._handle = _call(
            call="fixTolerance",
            shape=self._handle,
            value=float(value),
            kind=ShapeType,
        )["shape"]

    def limitTolerance(self, tmin, tmax=0.0, ShapeType="Shape"):
        """Bound the selected sub-shapes' tolerances (`limitTolerance`).

        ``tmin == tmax`` forces the value, ``tmin == 0`` caps at ``tmax``, and
        ``tmax`` at or below ``tmin`` raises the minimum to ``tmin``. Copies the
        shape like `fixTolerance`; answers whether anything changed.
        """
        answer = _call(
            call="limitTolerance",
            shape=self._handle,
            tmin=float(tmin),
            tmax=float(tmax),
            kind=ShapeType,
        )
        self._handle = answer["shape"]
        return answer["changed"]

    @property
    def Orientation(self):
        """The orientation, `Forward`/`Reversed`/`Internal`/`External` (`orientation`)."""
        return _call(call="orientation", shape=self._handle)["orientation"]

    def isPartner(self, other):
        """Whether `other` is the same body across a move (`isPartner`)."""
        return _call(
            call="isPartner", shape=self._handle, other=_handle_of(other)
        )["partner"]

    def isSeam(self, face):
        """Whether this edge is a seam of `face` (`isSeam`)."""
        return _call(call="isSeam", shape=self._handle, face=_handle_of(face))["seam"]

    def outerWire(self):
        """The outer boundary wire (`outerWire`), or ``None``."""
        wire = _call(call="outerWire", shape=self._handle)["wire"]
        return None if wire is None else _shape_from_handle(wire)

    def subShapesOfType(self, kind):
        """The aggregate's members of `kind` (`subShapesOfType`)."""
        return [
            _shape_from_handle(handle)
            for handle in _call(
                call="subShapesOfType", shape=self._handle, kind=str(kind)
            )["shapes"]
        ]

    def shellFreeEdges(self):
        """A shell's boundary edges (`shellFreeEdges`)."""
        return [
            _shape_from_handle(handle)
            for handle in _call(call="shellFreeEdges", shape=self._handle)["shapes"]
        ]

    def splitEdge(self, parameters):
        """Split this edge at curve `parameters` (`splitEdge`)."""
        answer = _call(
            call="splitEdge",
            shape=self._handle,
            parameters=[float(parameter) for parameter in parameters],
        )
        shapes = answer.get("shapes")
        return [
            _shape_from_handle(handle) for handle in (shapes or [answer["shape"]])
        ]

    def discretize(self, mode, value, curvature=0.1, minimum=2, first=None, last=None):
        """Sample this edge into points (`edgeDiscretize`) as ``FreeCAD.Vector``."""
        request = {
            "call": "edgeDiscretize",
            "shape": self._handle,
            "mode": int(mode),
            "value": float(value),
            "curvature": float(curvature),
            "minimum": int(minimum),
        }
        if first is not None:
            request["first"] = float(first)
        if last is not None:
            request["last"] = float(last)
        points = _call(**request)["points"]
        return [_facade().Vector(*point) for point in points]

    def toNurbs(self):
        """A copy with every curve and surface as NURBS (`toNurbs`)."""
        return _shape_from_handle(_call(call="toNurbs", shape=self._handle)["shape"])

    def sewShape(self, tolerance=1e-7):
        """Sew the faces together within `tolerance` (`sew`)."""
        return _shape_from_handle(
            _call(call="sew", shape=self._handle, tolerance=float(tolerance))["shape"]
        )

    def makeWires(self, tolerance=1e-7):
        """Sort the edges into wires (`makeWires`)."""
        return _shape_from_handle(
            _call(
                call="makeWires", shape=self._handle, tolerance=float(tolerance)
            )["shape"]
        )

    def connectEdgesToWires(self, shared=True, tolerance=1e-7):
        """Connect the edges into wires (`connectEdgesToWires`)."""
        return _shape_from_handle(
            _call(
                call="connectEdgesToWires",
                shape=self._handle,
                shared=bool(shared),
                tolerance=float(tolerance),
            )["shape"]
        )

    def makeOffsetShape(
        self, offset, tolerance=0.0, inter=False, self_inter=False, offsetMode=0, join=0, fill=False
    ):
        """Offset the faces by `offset` (`makeOffset`).

        Upstream's `tolerance`, `inter`, `self_inter`, `offsetMode` and `fill` are
        accepted for signature compatibility; the doorway runs the plain face offset.
        """
        del tolerance, inter, self_inter, offsetMode, fill
        return _shape_from_handle(
            _call(
                call="makeOffset",
                shape=self._handle,
                distance=float(offset),
                join=int(join),
            )["shape"]
        )

    def makeOffset2D(
        self, offset, join=0, fill=False, openResult=False, intersection=False
    ):
        """Offset this planar shape by ``offset`` (`makeOffset2D`).

        ``join`` is upstream's join kind (0 arc, 1 tangent, 2 intersection);
        ``fill`` closes the band between the source and its offset; ``openResult``
        keeps an open wire's offset open; ``intersection`` offsets a compound's
        children collectively.
        """
        return _shape_from_handle(
            _call(
                call="makeOffset2D",
                shape=self._handle,
                offset=float(offset),
                join=int(join),
                fill=bool(fill),
                openResult=bool(openResult),
                intersection=bool(intersection),
            )["shape"]
        )

    def makeThickness(
        self, faces, offset, tolerance=0.0, inter=False, self_inter=False, offset_mode=0, join=0
    ):
        """Hollow the solid by `offset`, leaving `faces` open (`makeThickness`)."""
        del inter, self_inter, offset_mode, join
        return _shape_from_handle(
            _call(
                call="makeThickness",
                shape=self._handle,
                thickness=float(offset),
                closingFaces=_handles(faces),
                tolerance=float(tolerance),
            )["shape"]
        )

    def revolve(self, center=None, axis=None, angle=360.0):
        """Revolve about the axis through `center` (`makeRevolution`)."""
        request = {"call": "makeRevolution", "shape": self._handle, "angle": float(angle)}
        if center is not None:
            request["center"] = _vector(center)
        if axis is not None:
            request["axis"] = _vector(axis)
        return _shape_from_handle(_call(**request)["shape"])

    def extrude(self, vector):
        """Sweep this shape along `vector` (`extrude`).

        A planar face becomes a solid; a wire becomes a face or shell. The result is a
        new handle and this shape is left alone, as upstream's binding does.
        """
        return _shape_from_handle(
            _call(call="extrude", shape=self._handle, vector=_vector(vector))["shape"]
        )

    def makeShapeFromMesh(self, mesh, tolerance=1e-6, sew=True):
        """Build a shape from a mesh's points and facets (`makeShapeFromMesh`).

        ``mesh`` may be a ``(points, facets)`` pair or an object exposing
        ``Points``/``Facets``. The result replaces this shape, as upstream mutates in
        place.
        """
        if hasattr(mesh, "Points") and hasattr(mesh, "Facets"):
            points, facets = mesh.Points, mesh.Facets
        else:
            points, facets = mesh
        self._handle = _call(
            call="makeShapeFromMesh",
            points=[_vector(point) for point in points],
            facets=[list(facet) for facet in facets],
            tolerance=float(tolerance),
            sew=bool(sew),
        )["shape"]
        self._mass_cache = None

    def mirror(self, point, normal):
        """The mirror image across the plane through `point` (`mirror`)."""
        return _shape_from_handle(
            _call(
                call="mirror",
                shape=self._handle,
                base=_vector(point),
                normal=_vector(normal),
            )["shape"]
        )

    def scale(self, factor, center=None):
        """The copy scaled by `factor` about `center` (`scale`)."""
        request = {"call": "scale", "shape": self._handle, "factor": float(factor)}
        if center is not None:
            request["center"] = _vector(center)
        return _shape_from_handle(_call(**request)["shape"])

    def scaled(self, factor, center=None):
        """A copy scaled by `factor` (`scale`), leaving this shape alone."""
        return self.scale(factor, center)


class _Curve2d:
    """A 2-D B-spline pcurve (`Part.Geom2d.BSplineCurve2d`) over a doorway payload.

    `Face.curveOnSurface` answers one of these; it shares the edge's parameterisation,
    so ``value(t)`` is the ``(u, v)`` of the 3-D point at edge parameter ``t``.
    """

    def __init__(self, payload):
        self._payload = payload

    @property
    def TypeId(self):
        return self._payload.get("type", "Part::Geom2dBSplineCurve")

    @property
    def Degree(self):
        return self._payload["degree"]

    @property
    def FirstParameter(self):
        return self._payload["first"]

    @property
    def LastParameter(self):
        return self._payload["last"]

    @property
    def ParameterRange(self):
        return (self.FirstParameter, self.LastParameter)

    def value(self, parameter):
        """The ``(u, v)`` point at ``parameter`` (rational de Boor)."""
        u = float(parameter)
        degree = int(self._payload["degree"])
        knots = []
        for knot, multiplicity in zip(self._payload["knots"], self._payload["multiplicities"]):
            knots.extend([float(knot)] * int(multiplicity))
        poles = self._payload["poles"]
        weights = self._payload.get("weights") or [1.0] * len(poles)
        rational = bool(self._payload.get("rational"))
        last = len(poles) - 1
        if u <= knots[degree]:
            span = degree
        elif u >= knots[last + 1]:
            span = last
        else:
            span = degree
            for index in range(degree, last + 1):
                if knots[index] <= u < knots[index + 1]:
                    span = index
                    break
        points = []
        for offset in range(degree + 1):
            index = span - degree + offset
            weight = float(weights[index]) if rational else 1.0
            points.append(
                [poles[index][0] * weight, poles[index][1] * weight, weight]
            )
        for order in range(1, degree + 1):
            for offset in range(degree, order - 1, -1):
                index = span - degree + offset
                denominator = knots[index + degree - order + 1] - knots[index]
                alpha = 0.0 if denominator == 0.0 else (u - knots[index]) / denominator
                points[offset] = [
                    (1.0 - alpha) * points[offset - 1][component]
                    + alpha * points[offset][component]
                    for component in range(3)
                ]
        x, y, weight = points[degree]
        if rational and weight != 0.0:
            return _facade().Vector2d(x / weight, y / weight)
        return _facade().Vector2d(x, y)

    def __repr__(self):
        return "<BSplineCurve2d object>"


class Surface:
    """A face's backing surface, over the ``surface`` payload.

    One class for every elementary kind, with the members only the kinds that have them
    carry: ``surface.Radius`` raises ``AttributeError`` on a plane, so ``hasattr`` matches
    upstream's per-kind classes (`Part.Plane` has no `Radius`).
    """

    def __init__(self, face, payload):
        """Wrap ``payload``; ``face`` answers the lazy `TypeId`."""
        self._face = face
        self._payload = payload

    def _kind(self):
        return self._payload.get("type", "surface")

    def _no_member(self, member):
        return AttributeError("a %s has no %s" % (self._kind(), member))

    def __repr__(self):
        """Show the upstream per-kind class name (`<Plane object>`).

        The registered id is `Part::GeomPlane`; upstream's class is `Part.Plane`, and
        its `repr` is the bare kind, so the module and `Geom` prefix are dropped.
        """
        name = self.TypeId or ""
        name = name.rpartition("::")[2]
        if name.startswith("Geom"):
            name = name[len("Geom"):]
        return "<%s object>" % (name or self._kind().capitalize())

    @property
    def TypeId(self):
        """The registered type name (`surfaceType`)."""
        return _call(call="surfaceType", shape=self._face._handle)["surfaceType"]

    @property
    def Location(self):
        """The plane/cylinder/cone origin or the sphere/torus centre."""
        kind = self._kind()
        if kind in ("plane", "cylinder", "cone"):
            return _facade().Vector(*self._payload["origin"])
        if kind in ("sphere", "torus"):
            return _facade().Vector(*self._payload["center"])
        raise self._no_member("Location")

    @property
    def Position(self):
        """A plane's origin."""
        if self._kind() != "plane":
            raise self._no_member("Position")
        return _facade().Vector(*self._payload["origin"])

    @property
    def Axis(self):
        """A plane's normal, or a surface of revolution's axis."""
        kind = self._kind()
        if kind == "plane":
            return _facade().Vector(*self._payload["normal"])
        if kind in ("cylinder", "sphere", "cone", "torus"):
            return _facade().Vector(*self._payload["axis"])
        raise self._no_member("Axis")

    @property
    def Center(self):
        """A cylinder/cone axis point, or a sphere/torus centre."""
        kind = self._kind()
        if kind in ("cylinder", "cone"):
            return _facade().Vector(*self._payload["origin"])
        if kind in ("sphere", "torus"):
            return _facade().Vector(*self._payload["center"])
        raise self._no_member("Center")

    @property
    def Radius(self):
        """A cylinder, sphere or cone radius."""
        if self._kind() not in ("cylinder", "sphere", "cone"):
            raise self._no_member("Radius")
        return self._payload["radius"]

    @property
    def SemiAngle(self):
        """A cone's semi-angle, in radians."""
        if self._kind() != "cone":
            raise self._no_member("SemiAngle")
        return self._payload["semiAngle"]

    @property
    def MajorRadius(self):
        """A torus's major radius."""
        if self._kind() != "torus":
            raise self._no_member("MajorRadius")
        return self._payload["majorRadius"]

    @property
    def MinorRadius(self):
        """A torus's minor radius."""
        if self._kind() != "torus":
            raise self._no_member("MinorRadius")
        return self._payload["minorRadius"]

    def value(self, u, v):
        """The 3D point at surface parameters ``(u, v)`` (`faceValueAt`)."""
        point = _call(
            call="faceValueAt", shape=self._face._handle, u=float(u), v=float(v)
        )["point"]
        return _facade().Vector(*point)

    def bounds(self):
        """The surface's untrimmed parameter bounds ``(u1, u2, v1, v2)`` (`surfaceBounds`)."""
        return tuple(_call(call="surfaceBounds", shape=self._face._handle)["bounds"])

    def parameter(self, point):
        """The ``(u, v)`` of ``point`` on the surface (`surfaceParameter`)."""
        return tuple(
            _call(
                call="surfaceParameter",
                shape=self._face._handle,
                point=_vector(point),
            )["parameter"]
        )

    def curvature(self, u, v):
        """The ``(min, max)`` principal curvatures at ``(u, v)`` (`surfaceCurvature`)."""
        return tuple(
            _call(
                call="surfaceCurvature",
                shape=self._face._handle,
                u=float(u),
                v=float(v),
            )["curvature"]
        )

    def normal(self, u, v):
        """The surface normal at ``(u, v)`` (`surfaceNormal`), with no face flip."""
        normal = _call(
            call="surfaceNormal",
            shape=self._face._handle,
            u=float(u),
            v=float(v),
        )["normal"]
        return _facade().Vector(*normal)

    def _periodicity(self):
        return _call(call="surfacePeriodicity", shape=self._face._handle)

    def isUPeriodic(self):
        """Whether the surface is periodic in U (`Geom_Surface::IsUPeriodic`)."""
        return bool(self._periodicity()["isUPeriodic"])

    def isVPeriodic(self):
        """Whether the surface is periodic in V (`Geom_Surface::IsVPeriodic`)."""
        return bool(self._periodicity()["isVPeriodic"])

    def UPeriod(self):
        """The U period, or 0 when the surface is not periodic in U."""
        return self._periodicity()["UPeriod"]

    def VPeriod(self):
        """The V period, or 0 when the surface is not periodic in V."""
        return self._periodicity()["VPeriod"]


class Curve:
    """An edge's analytic curve, over the ``curve`` payload.

    The members exist only on the kinds that carry them, as upstream's class split does:
    a line has no `StartPoint`, a circle has no `MajorRadius`.
    """

    def __init__(self, shape, payload):
        """Wrap ``payload``; ``shape`` answers `value`/`tangent`/`isClosed`."""
        self._shape = shape
        self._payload = payload

    def _kind(self):
        return self._payload.get("type", "curve")

    def _no_member(self, member):
        return AttributeError("a %s has no %s" % (self._kind(), member))

    def _short_name(self):
        return self._kind().rpartition("::")[2] or self._kind()

    def __repr__(self):
        """Show the upstream per-kind class name (`<Line object>`)."""
        name = self._short_name()
        if name.startswith("Geom"):
            name = name[len("Geom"):]
        return "<%s object>" % (name or "Curve")

    @property
    def TypeId(self):
        """The registered type name (`curveType`)."""
        return _call(call="curveType", shape=self._shape._handle)["curveType"]

    def _range(self):
        """The bounded parameter range, when the curve is bounded."""
        if "first" in self._payload and "last" in self._payload:
            return (self._payload["first"], self._payload["last"])
        # A full circle or ellipse has no `first`/`last` in the payload; it is one
        # period, which is what upstream's `ParameterRange` reports.
        if self._short_name() in ("GeomCircle", "GeomEllipse"):
            return (0.0, _TAU)
        return None

    @property
    def StartPoint(self):
        """The point at the start of a bounded curve."""
        start = self._payload.get("start")
        if start is not None:
            return _facade().Vector(*start)
        bounds = self._range()
        if bounds is None:
            raise self._no_member("StartPoint")
        return self.value(bounds[0])

    @property
    def EndPoint(self):
        """The point at the end of a bounded curve."""
        end = self._payload.get("end")
        if end is not None:
            return _facade().Vector(*end)
        bounds = self._range()
        if bounds is None:
            raise self._no_member("EndPoint")
        return self.value(bounds[1])

    @property
    def ParameterRange(self):
        """The bounded parameter range, `(first, last)`."""
        bounds = self._range()
        if bounds is None:
            raise self._no_member("ParameterRange")
        return bounds

    @property
    def Center(self):
        """A circle's or an ellipse's centre."""
        if self._short_name() not in (
            "GeomCircle",
            "GeomArcOfCircle",
            "GeomEllipse",
            "GeomArcOfEllipse",
        ):
            raise self._no_member("Center")
        return _facade().Vector(*self._payload["center"])

    @property
    def Axis(self):
        """A circle's or an ellipse's plane normal."""
        if self._short_name() not in (
            "GeomCircle",
            "GeomArcOfCircle",
            "GeomEllipse",
            "GeomArcOfEllipse",
        ):
            raise self._no_member("Axis")
        return _facade().Vector(*self._payload["normal"])

    @property
    def Radius(self):
        """A circle's radius."""
        if self._short_name() not in ("GeomCircle", "GeomArcOfCircle"):
            raise self._no_member("Radius")
        return self._payload["radius"]

    @property
    def MajorRadius(self):
        """An ellipse's major radius."""
        if self._short_name() not in ("GeomEllipse", "GeomArcOfEllipse"):
            raise self._no_member("MajorRadius")
        return self._payload["majorRadius"]

    @property
    def MinorRadius(self):
        """An ellipse's minor radius."""
        if self._short_name() not in ("GeomEllipse", "GeomArcOfEllipse"):
            raise self._no_member("MinorRadius")
        return self._payload["minorRadius"]

    def value(self, parameter):
        """The point at ``parameter`` (`valueAt`)."""
        return self._shape.valueAt(parameter)

    def tangent(self, parameter):
        """The unit tangent at ``parameter`` (`tangent`)."""
        return self._shape.tangentAt(parameter)

    def isClosed(self):
        """Whether the curve is closed (`isClosed`)."""
        return self._shape.isClosed()


#: A full curve kind → the arc kind `toShape(first, last)` trims it to.
_ARC_OF = {
    "Part::GeomCircle": "Part::GeomArcOfCircle",
    "Part::GeomEllipse": "Part::GeomArcOfEllipse",
}


class Point:
    """A 3-D point (`Part.Point`), whose `toShape()` is a `Vertex`.

    Upstream's `Part.Point` is a geometry value, not a shape: it carries the
    coordinates and builds the topological vertex on demand, through the same
    `makeVertex` verb `Part.Vertex` uses.
    """

    def __init__(self, x=0.0, y=0.0, z=0.0):
        self.X, self.Y, self.Z = _point3(x, y, z)

    def __repr__(self):
        return "<Point object>"

    def toShape(self):
        """The `Vertex` at this point (`makeVertex`)."""
        return Vertex([self.X, self.Y, self.Z])

    def copy(self):
        """An independent copy (`Geometry.copy`)."""
        return Point(self.X, self.Y, self.Z)


class GeometryCurve(Curve):
    """A standalone analytic curve (upstream's `Part.GeometryCurve`).

    Unlike the `Curve` an edge reports, this describes geometry no edge owns yet: it
    carries the same object the `curve` read answers (a `type` plus its frame), so
    `toShape()` parks the edge with the doorway's `makeEdge` and `value`/`tangent`
    read that edge. The read and the write are therefore one shape: an edge's curve
    can be taken apart, changed and rebuilt without a second vocabulary.

    Only the kinds the seam can bound are constructible: an infinite line, hyperbola
    or parabola has no edge, and `makeEdge` refuses it by name.
    """

    def __init__(self, curve):
        self._curve = curve
        Curve.__init__(self, None, curve)

    def copy(self):
        """An independent copy of this curve (`Geometry.copy`)."""
        clone = type(self).__new__(type(self))
        clone._curve = dict(self._curve)
        clone._payload = clone._curve
        clone._shape = None
        return clone

    def _handle(self, first=None, last=None):
        """The edge handle this curve bounds (`makeEdge`)."""
        descriptor = self._curve
        if first is not None or last is not None:
            descriptor = dict(descriptor)
            descriptor["type"] = _ARC_OF.get(
                descriptor.get("type"), descriptor.get("type")
            )
            descriptor["first"] = float(first)
            descriptor["last"] = float(last)
        return _call(call="makeEdge", curve=descriptor)["shape"]

    def _shape_for_read(self):
        """The edge `value`/`tangent` read, built once and kept."""
        if self._shape is None:
            self._shape = Edge(self._handle())
        return self._shape

    @property
    def TypeId(self):
        """The registered type name the description carries."""
        return self._curve.get("type")

    def toShape(self, first=None, last=None):
        """The edge this curve bounds; `first`/`last` trim a full kind to an arc."""
        return Edge(self._handle(first, last))

    def value(self, parameter):
        """The point at ``parameter`` (`valueAt` on the built edge)."""
        return self._shape_for_read().valueAt(parameter)

    def tangent(self, parameter):
        """The unit tangent at ``parameter`` (`tangent` on the built edge)."""
        return self._shape_for_read().tangentAt(parameter)

    def isClosed(self):
        """Whether the curve is a full turn (a circle or an ellipse)."""
        return self._short_name() in ("GeomCircle", "GeomEllipse")


class LineSegment(GeometryCurve):
    """A straight segment between two points (`Part.LineSegment`)."""

    def __init__(self, start=None, end=None):
        if start is None:
            start = (0.0, 0.0, 0.0)
        if end is None:
            end = (0.0, 0.0, 0.0)
        GeometryCurve.__init__(
            self,
            {
                "type": "Part::GeomLineSegment",
                "start": _vector(start),
                "end": _vector(end),
            },
        )


class Circle(GeometryCurve):
    """A full circle (`Part.Circle`), by centre, plane normal and radius."""

    def __init__(self, center=None, normal=None, radius=1.0):
        if center is None:
            center = (0.0, 0.0, 0.0)
        if normal is None:
            normal = (0.0, 0.0, 1.0)
        GeometryCurve.__init__(
            self,
            {
                "type": "Part::GeomCircle",
                "center": _vector(center),
                "normal": _vector(normal),
                "radius": float(radius),
            },
        )


class ArcOfCircle(GeometryCurve):
    """A circular arc (`Part.ArcOfCircle`), from a circle or three points.

    Two forms, as the desktop accepts: `(circle, first, last)` is the arc of an
    existing `Circle` between two angles (Draft's `orientEdge` path), and
    `(p1, p2, p3)` solves the circumcircle itself. The three-point form follows the
    ordering through `p2`, so both the sweep direction and the plane normal come from
    the points.
    """

    def __init__(self, circle, first=None, last=None):
        if not isinstance(circle, Circle):
            if first is None or last is None:
                raise TypeError(
                    "Part.ArcOfCircle expects (Part.Circle, first, last) or three points"
                )
            GeometryCurve.__init__(self, _arc_through_points(circle, first, last))
            return
        if first is None or last is None:
            raise TypeError(
                "Part.ArcOfCircle(circle, first, last) needs both angles"
            )
        descriptor = dict(circle._curve)
        descriptor["type"] = "Part::GeomArcOfCircle"
        descriptor["first"] = float(first)
        descriptor["last"] = float(last)
        GeometryCurve.__init__(self, descriptor)


class Ellipse(GeometryCurve):
    """A full ellipse in the XY plane (`Part.Ellipse`), by centre and radii."""

    def __init__(self, center=None, majorRadius=1.0, minorRadius=1.0, normal=None):
        if center is None:
            center = (0.0, 0.0, 0.0)
        if normal is None:
            normal = (0.0, 0.0, 1.0)
        GeometryCurve.__init__(
            self,
            {
                "type": "Part::GeomEllipse",
                "center": _vector(center),
                "normal": _vector(normal),
                "majorRadius": float(majorRadius),
                "minorRadius": float(minorRadius),
            },
        )


class ArcOfEllipse(GeometryCurve):
    """The arc of an `Ellipse` between two parameters (`Part.ArcOfEllipse`)."""

    def __init__(self, ellipse, first, last):
        if not isinstance(ellipse, Ellipse):
            raise TypeError("Part.ArcOfEllipse expects (Part.Ellipse, first, last)")
        descriptor = dict(ellipse._curve)
        descriptor["type"] = "Part::GeomArcOfEllipse"
        descriptor["first"] = float(first)
        descriptor["last"] = float(last)
        GeometryCurve.__init__(self, descriptor)


def _copy_spline_state(state):
    """A B-spline state's lists copied, so an edit can be prepared in isolation."""
    if state is None:
        return None
    clone = dict(state)
    clone["poles"] = [list(pole) for pole in state.get("poles", [])]
    for key in ("weights", "knots", "mults"):
        if key in state:
            clone[key] = list(state[key])
    return clone


class BSplineCurve(GeometryCurve):
    """A B-spline curve (`Part.BSplineCurve`) over the shared state value.

    Unlike the analytic kinds, it keeps the whole control-point description —
    degree, poles, weights, distinct knots, multiplicities and the periodic flag —
    as one value (`bsplineCurveState`). Every read answers from that value, every
    kernel edit goes through the one `bsplineCurveEdit` (`BsplineEdit`) seam, and
    `toShape()` parks the edge the state describes (`bsplineCurveToShape`). The
    browser and the desktop therefore edit the same curve without a handle
    registry: the state travels as JSON.
    """

    def __init__(
        self,
        poles=None,
        mults=None,
        knots=None,
        periodic=False,
        degree=3,
        weights=None,
        CheckRational=True,
    ):
        """`Part.BSplineCurve()` or `BSplineCurve(poles, mults, knots, periodic,
        degree, weights, CheckRational)`, in upstream's positional order.

        An omitted knot vector is uniform on `[0, 1]` and omitted multiplicities
        follow the clamped rule, exactly as `buildFromPolesMultsKnots` guesses
        them. `CheckRational` is accepted for parity; the state always carries its
        explicit weights and `isRational` is derived from them.
        """
        GeometryCurve.__init__(
            self, {"type": "Part::GeomBSplineCurve", "mode": "empty"}
        )
        self._state = None
        if poles is not None:
            state = {
                "degree": int(degree),
                "poles": [_vector(pole) for pole in poles],
                "periodic": bool(periodic),
            }
            if mults is not None:
                state["mults"] = [int(mult) for mult in mults]
            if knots is not None:
                state["knots"] = [float(knot) for knot in knots]
            if weights is not None:
                state["weights"] = [float(weight) for weight in weights]
            self._set_state(_call(call="bsplineCurveState", state=state)["state"])

    def _set_state(self, state):
        self._state = state
        self._curve = {"type": "Part::GeomBSplineCurve", "mode": "state"}
        self._payload = self._curve
        self._shape = None

    def _require_state(self):
        if self._state is None:
            raise ValueError(
                "the B-spline is empty; build it from poles or interpolate it"
            )
        return self._state

    @staticmethod
    def _index(length, index):
        """A 1-based OCCT index validated against ``length``."""
        index = int(index)
        if index < 1 or index > length:
            raise IndexError("index out of range")
        return index

    def _apply_edit(self, edit):
        """Run one `BsplineEdit` through the doorway and keep the reported state."""
        state = self._require_state()
        edited = _call(call="bsplineCurveEdit", state=state, edit=edit)["state"]
        self._set_state(edited)

    def interpolate(self, points, periodic=False):
        """Interpolate the curve through ``points`` (`makeBSplineEdge`).

        The kernel interpolates; the state is then read back off the edge it built,
        so the class edits the very curve the interpolation produced.
        """
        handle = _call(
            call="makeBSplineEdge",
            points=[_vector(point) for point in points],
            periodic=bool(periodic),
        )["shape"]
        try:
            state = _call(call="bsplineCurveState", shape=handle)["state"]
        finally:
            _call(call="release", shape=handle)
        self._set_state(state)
        return self

    def buildFromPoles(self, poles, degree=3, periodic=False):
        """Build the curve from control ``poles`` (`bsplineCurveState`).

        The degree is capped at `len(poles) - 1`, as upstream's
        `buildFromPoles` does for a clamped curve.
        """
        self._set_state(
            _call(
                call="bsplineCurveState",
                state={
                    "degree": int(degree),
                    "poles": [_vector(pole) for pole in poles],
                    "periodic": bool(periodic),
                },
            )["state"]
        )
        return self

    @property
    def Degree(self):
        """The polynomial degree."""
        return self._require_state()["degree"]

    @property
    def NbPoles(self):
        """The number of control poles."""
        return len(self._require_state()["poles"])

    def getPole(self, index):
        """Pole ``index`` (1-based) as a `Vector`."""
        state = self._require_state()
        position = self._index(len(state["poles"]), index)
        return _facade().Vector(*state["poles"][position - 1])

    def getPoles(self):
        """Every pole, in order."""
        state = self._require_state()
        return [_facade().Vector(*pole) for pole in state["poles"]]

    def getWeight(self, index):
        """The weight of pole ``index`` (1-based)."""
        state = self._require_state()
        position = self._index(len(state["weights"]), index)
        return state["weights"][position - 1]

    def getWeights(self):
        """One weight per pole, in order."""
        return list(self._require_state()["weights"])

    def isRational(self):
        """Whether a weight departs from one."""
        return bool(self._require_state().get("rational", False))

    def isPeriodic(self):
        """Whether the curve closes on itself."""
        if self._state is None:
            return False
        return bool(self._state.get("periodic", False))

    def getKnot(self, index):
        """The `index`-th distinct knot (1-based)."""
        state = self._require_state()
        position = self._index(len(state["knots"]), index)
        return state["knots"][position - 1]

    def getKnots(self):
        """The distinct knots, in increasing order."""
        return list(self._require_state()["knots"])

    def getMultiplicity(self, index):
        """The multiplicity of the `index`-th distinct knot (1-based)."""
        state = self._require_state()
        position = self._index(len(state["mults"]), index)
        return state["mults"][position - 1]

    def getMultiplicities(self):
        """The multiplicity of each distinct knot, in order."""
        return list(self._require_state()["mults"])

    @property
    def FirstParameter(self):
        """The first parameter of the curve's domain."""
        return self._require_state()["first"]

    @property
    def LastParameter(self):
        """The last parameter of the curve's domain."""
        return self._require_state()["last"]

    def increaseDegree(self, degree):
        """Raise the degree to ``degree`` (`Geom_BSplineCurve::IncreaseDegree`)."""
        self._apply_edit({"kind": "increaseDegree", "degree": int(degree)})

    def increaseMultiplicity(self, *args):
        """Raise one knot (or an index range) to multiplicity ``mult``.

        Two arguments name one unique knot; three name an inclusive index range
        (`Geom_BSplineCurve::IncreaseMultiplicity`).
        """
        if len(args) == 2:
            index, multiplicity = args
            self._apply_edit(
                {
                    "kind": "increaseMultiplicity",
                    "index": int(index),
                    "multiplicity": int(multiplicity),
                }
            )
        elif len(args) == 3:
            from_index, to_index, multiplicity = args
            self._apply_edit(
                {
                    "kind": "increaseMultiplicityRange",
                    "fromIndex": int(from_index),
                    "toIndex": int(to_index),
                    "multiplicity": int(multiplicity),
                }
            )
        else:
            raise TypeError(
                "increaseMultiplicity expects (index, mult) or (fromIndex, toIndex, mult)"
            )

    def incrementMultiplicity(self, fromIndex, toIndex, increment):
        """Raise a knot range's multiplicities by ``increment``."""
        self._apply_edit(
            {
                "kind": "incrementMultiplicity",
                "fromIndex": int(fromIndex),
                "toIndex": int(toIndex),
                "increment": int(increment),
            }
        )

    def insertKnots(self, knots, mults, add=True):
        """Insert each knot with the given multiplicity.

        With ``add`` an existing knot's multiplicity is increased, otherwise it is
        set to the given value (`Geom_BSplineCurve::InsertKnots`).
        """
        self._apply_edit(
            {
                "kind": "insertKnots",
                "knots": [float(knot) for knot in knots],
                "mults": [int(mult) for mult in mults],
                "tolerance": 0.0,
                "add": bool(add),
            }
        )

    def setKnot(self, index, value, multiplicity=None):
        """Assign unique knot ``index`` (and optionally its multiplicity).

        The value must stay strictly increasing and a multiplicity may only be
        raised, as `Geom_BSplineCurve::SetKnot` requires.
        """
        state = self._require_state()
        position = self._index(len(state["knots"]), index)
        value = float(value)
        if position > 1 and value <= state["knots"][position - 2]:
            raise ValueError("knot value is not increasing")
        if position < len(state["knots"]) and value >= state["knots"][position]:
            raise ValueError("knot value is not increasing")
        edit = {"kind": "setKnot", "index": position, "value": value}
        if multiplicity is not None:
            multiplicity = int(multiplicity)
            if (
                multiplicity < state["mults"][position - 1]
                or multiplicity > state["degree"]
            ):
                raise ValueError("invalid knot multiplicity")
            edit["multiplicity"] = multiplicity
        self._apply_edit(edit)

    def setPole(self, index, point, weight=None):
        """Move pole ``index`` (and optionally set its weight)."""
        state = self._require_state()
        position = self._index(len(state["poles"]), index)
        updated = _copy_spline_state(state)
        updated["poles"][position - 1] = _vector(point)
        if weight is not None:
            weight = float(weight)
            if not weight > 0.0:
                raise ValueError("weight must be positive")
            updated["weights"][position - 1] = weight
        self._set_state(_call(call="bsplineCurveState", state=updated)["state"])

    def setWeight(self, index, weight):
        """Set the weight of pole ``index``; a positive weight is required."""
        state = self._require_state()
        position = self._index(len(state["weights"]), index)
        weight = float(weight)
        if not weight > 0.0:
            raise ValueError("weight must be positive")
        updated = _copy_spline_state(state)
        updated["weights"][position - 1] = weight
        self._set_state(_call(call="bsplineCurveState", state=updated)["state"])

    def segment(self, u1, u2):
        """Restrict the curve in place (`Geom_BSplineCurve::Segment`).

        Restricting to the current domain is a no-op, as upstream's binding is.
        """
        state = self._require_state()
        u1, u2 = float(u1), float(u2)
        if u1 > u2:
            raise ValueError("segment: the first parameter is past the last")
        if u1 == state["first"] and u2 == state["last"]:
            return None
        self._apply_edit({"kind": "segment", "first": u1, "last": u2})

    def removeKnot(self, index, mult, tol):
        """Reduce a knot to multiplicity ``mult`` (`RemoveKnot`).

        Answers whether the curve changed, as upstream's binding does; a kernel
        refusal (or an already-reduced knot) answers ``False``/``True`` without
        changing the state.
        """
        state = self._require_state()
        position = self._index(len(state["knots"]), index)
        mult = int(mult)
        if mult >= state["mults"][position - 1]:
            return True
        before = (list(state["knots"]), list(state["mults"]))
        edited = _call(
            call="bsplineCurveEdit",
            state=state,
            edit={
                "kind": "removeKnot",
                "index": position,
                "multiplicity": mult,
                "tolerance": float(tol),
            },
        )["state"]
        self._set_state(edited)
        return before != (list(edited["knots"]), list(edited["mults"]))

    def setPeriodic(self):
        """Convert to the periodic form (`Geom_BSplineCurve::SetPeriodic`)."""
        if self._require_state()["periodic"]:
            return None
        self._apply_edit({"kind": "setPeriodicity", "periodic": True})

    def setNotPeriodic(self):
        """Convert out of the periodic form (`Geom_BSplineCurve::SetNotPeriodic`)."""
        if not self._require_state()["periodic"]:
            return None
        self._apply_edit({"kind": "setPeriodicity", "periodic": False})

    def copy(self):
        """An independent copy (`Geometry.copy`)."""
        clone = type(self).__new__(type(self))
        clone._curve = dict(self._curve)
        clone._payload = clone._curve
        clone._shape = None
        clone._state = _copy_spline_state(self._state)
        return clone

    def _handle(self, first=None, last=None):
        """The edge this B-spline bounds (`bsplineCurveToShape`)."""
        if first is not None or last is not None:
            raise ValueError("Part.BSplineCurve.toShape: trimming is not bound in this build")
        return _call(call="bsplineCurveToShape", state=self._require_state())["shape"]


class GeometrySurface:
    """A standalone elementary surface (`Part.GeometrySurface`).

    `toShape(u1, u2, v1, v2)` builds the face over a parameter rectangle with the
    doorway's `makeFaceOnBand`; the rectangle is required because a plane, cylinder
    and sphere are all unbounded.
    """

    def __init__(self, surface):
        self._surface = surface

    #: The surface kinds whose U parameter wraps, with OCCT's period for it.
    _PERIODIC_U = {
        "cylinder": 2.0 * math.pi,
        "sphere": 2.0 * math.pi,
        "cone": 2.0 * math.pi,
        "torus": 2.0 * math.pi,
    }

    def __repr__(self):
        return "<%s object>" % type(self).__name__

    def isUPeriodic(self):
        """Whether the surface wraps in U (`Geom_Surface::IsUPeriodic`)."""
        return self._surface.get("type") in self._PERIODIC_U

    def isVPeriodic(self):
        """Whether the surface wraps in V (`Geom_Surface::IsVPeriodic`)."""
        return self._surface.get("type") == "torus"

    def UPeriod(self):
        """The U period, or 0 when the surface is not periodic in U."""
        return self._PERIODIC_U.get(self._surface.get("type"), 0.0)

    def VPeriod(self):
        """The V period, or 0 when the surface is not periodic in V."""
        return 2.0 * math.pi if self.isVPeriodic() else 0.0

    def toShape(self, u1, u2, v1, v2):
        """The face over `[u1, u2] × [v1, v2]` (`makeFaceOnBand`)."""
        return _shape_from_handle(
            _call(
                call="makeFaceOnBand",
                surface=self._surface,
                u1=float(u1),
                u2=float(u2),
                v1=float(v1),
                v2=float(v2),
            )["shape"]
        )

    def copy(self):
        """An independent copy (`Geometry.copy`)."""
        clone = type(self).__new__(type(self))
        clone._surface = dict(self._surface)
        return clone


class Plane(GeometrySurface):
    """An infinite plane (`Part.Plane`) through `origin` with `normal`."""

    def __init__(self, origin=None, normal=None):
        origin = (0.0, 0.0, 0.0) if origin is None else origin
        normal = (0.0, 0.0, 1.0) if normal is None else normal
        direction = _unit(_vector(normal))
        x_dir = _perpendicular(direction)
        y_dir = _cross(direction, x_dir)
        GeometrySurface.__init__(
            self,
            {
                "type": "plane",
                "origin": _vector(origin),
                "normal": direction,
                "xDir": x_dir,
                "yDir": y_dir,
            },
        )

    @property
    def Location(self):
        """The plane's origin as a `FreeCAD.Vector`."""
        return _facade().Vector(*self._surface["origin"])

    @property
    def Axis(self):
        """The plane's normal as a `FreeCAD.Vector`."""
        return _facade().Vector(*self._surface["normal"])


class Cylinder(GeometrySurface):
    """An infinite cylindrical surface (`Part.Cylinder`), not `makeCylinder`."""

    def __init__(self, radius=1.0, center=None, axis=None):
        center = (0.0, 0.0, 0.0) if center is None else center
        direction = _unit(_vector((0.0, 0.0, 1.0) if axis is None else axis))
        GeometrySurface.__init__(
            self,
            {
                "type": "cylinder",
                "origin": _vector(center),
                "axis": direction,
                "xDir": _perpendicular(direction),
                "radius": float(radius),
                "direct": True,
            },
        )


class Sphere(GeometrySurface):
    """A spherical surface (`Part.Sphere`), not `makeSphere`."""

    def __init__(self, radius=1.0, center=None, axis=None):
        center = (0.0, 0.0, 0.0) if center is None else center
        direction = _unit(_vector((0.0, 0.0, 1.0) if axis is None else axis))
        GeometrySurface.__init__(
            self,
            {
                "type": "sphere",
                "center": _vector(center),
                "axis": direction,
                "xDir": _perpendicular(direction),
                "radius": float(radius),
                "direct": True,
            },
        )


class BSplineSurface:
    """A B-spline surface from a pole grid (`Part.BSplineSurface`).

    `buildFromPolesMultsKnots` accepts upstream's signature; the doorway builds the
    interpolating surface through the poles. Sculpt's quad patch is a 4 x 4 grid
    whose boundary points are collinear with the shared corners, so the sewn shell
    stays G0 either way.
    """

    def __init__(self):
        self._poles = None

    def __repr__(self):
        return "<BSplineSurface object>"

    def buildFromPolesMultsKnots(
        self,
        poles,
        mults=None,
        knots=None,
        udegree=3,
        vdegree=3,
        uperiodic=False,
        vperiodic=False,
        ucheck=False,
        vcheck=False,
    ):
        """Adopt the pole grid (upstream `Geom_BSplineSurface` builder)."""
        del mults, knots, udegree, vdegree, uperiodic, vperiodic, ucheck, vcheck
        rows = [[_vector(point) for point in row] for row in poles]
        if len(rows) < 2 or any(len(row) < 2 for row in rows):
            raise ValueError("a B-spline surface needs at least a 2 x 2 pole grid")
        self._poles = rows

    def toShape(self):
        """The face over the whole parameter domain (`BSplineSurface.toShape`)."""
        if self._poles is None:
            raise ValueError(
                "BSplineSurface.toShape needs buildFromPolesMultsKnots first"
            )
        return _shape_from_handle(
            _call(call="bsplineSurfaceFace", rows=self._poles)["shape"]
        )


def makeLine(start, end):
    """Build a straight edge between two points (`Part.makeLine`)."""
    return LineSegment(start, end).toShape()


def makeCircle(radius, center=None, normal=None):
    """Build a full circular edge (`Part.makeCircle`)."""
    return Circle(center, normal, radius).toShape()


def makeEllipse(center, majorRadius, minorRadius, normal=None):
    """Build a full elliptical edge (`Part.makeEllipse`)."""
    return Ellipse(center, majorRadius, minorRadius, normal).toShape()


def makeLoft(wires, solid=False, ruled=False, closed=False, max_degree=5, op=None):
    """Loft through section wires (`makeLoft`).

    `ruled`, `closed`, `max_degree` and `op` are accepted for upstream signature
    compatibility; the doorway builds the default smoothed, open loft.
    """
    del ruled, closed, max_degree, op
    return _shape_from_handle(
        _call(call="makeLoft", wires=_handles(wires), solid=bool(solid))["shape"]
    )


def makeRuledSurface(first, second):
    """Build a ruled surface between two curves (`makeRuledSurface`)."""
    return _shape_from_handle(
        _call(
            call="makeRuledSurface",
            first=_handle_of(first),
            second=_handle_of(second),
        )["shape"]
    )


def makeFilledFace(edges):
    """Fill the boundary edges with a face (`makeFilledFace`)."""
    return _shape_from_handle(
        _call(call="makeFilledFace", edges=_handles(edges))["shape"]
    )


def makeShellFromWires(wires):
    """One face per wire, sewn into a shell (`makeShellFromWires`)."""
    return _shape_from_handle(
        _call(call="makeShellFromWires", wires=_handles(wires))["shape"]
    )


def makeFace(wires):
    """Build a face from boundary wires (`Part.makeFace`)."""
    return _shape_from_handle(_call(call="makeFace", wires=_handles(wires))["shape"])


def makeShell(faces):
    """Sew faces into a shell (`Part.makeShell`)."""
    return _shape_from_handle(_call(call="makeShell", faces=_handles(faces))["shape"])


def makeSolid(shell):
    """Turn one closed shell into a solid (`Part.makeSolid`)."""
    return _shape_from_handle(_call(call="makeSolid", shell=_handle_of(shell))["shape"])


def makeSweepSurface(path, profile, tolerance=0.0, fillMode=0):
    """Sweep `profile` along `path` (`Part.makeSweepSurface`).

    `fillMode` is accepted for upstream signature compatibility; the doorway runs the
    plain pipe sweep.
    """
    del fillMode
    return _shape_from_handle(
        _call(
            call="makePipe",
            spine=_handle_of(path),
            profile=_handle_of(profile),
            tolerance=float(tolerance),
        )["shape"]
    )


def _placed(request, pnt, dir, base, direction):
    """Add `base`/`direction` to ``request`` from `pnt`/`dir` or their long aliases.

    Upstream spells the primitive placement `pnt`/`dir`; the doorway spells it
    `base`/`direction`, and a few in-tree callers use the long names. Both work.
    """
    if pnt is None:
        pnt = base
    if dir is None:
        dir = direction
    if pnt is not None:
        request["base"] = _vector(pnt)
    if dir is not None:
        request["direction"] = _vector(dir)
    return request


class Vertex(Shape):
    """A topological vertex (`Part.Vertex`), built from a point."""

    def __init__(self, point):
        if _is_handle(point):
            Shape.__init__(self, point)
            return
        Shape.__init__(self, _call(call="makeVertex", point=_vector(point))["shape"])


class Edge(Shape):
    """A topological edge (`Part.Edge`).

    The doorway builds an edge from a curve only through its curve verbs, not a
    generic `makeEdge`, so this accepts an existing edge shape (or its handle).
    """

    def __init__(self, value):
        if _is_handle(value):
            Shape.__init__(self, value)
        elif isinstance(value, Shape):
            Shape.__init__(self, value._handle)
        else:
            raise TypeError("Part.Edge needs an edge shape or a shape handle")

    @property
    def Degenerated(self):
        """Whether the 3D curve collapses to a point (`isDegenerate`)."""
        return _call(call="isDegenerate", shape=self._handle)["degenerate"]

    def getParameterByLength(self, length, tolerance=1e-7):
        """The curve parameter at arc length ``length`` (`edgeParameterByLength`).

        A negative length counts back from the end, and a length outside the edge
        raises, as upstream's `Edge.getParameterByLength`.
        """
        return _call(
            call="edgeParameterByLength",
            shape=self._handle,
            length=float(length),
            tolerance=float(tolerance),
        )["parameter"]

    def curvatureAt(self, parameter):
        """The curvature at curve parameter ``parameter`` (`edgeCurvatureAt`)."""
        return _call(
            call="edgeCurvatureAt", shape=self._handle, parameter=float(parameter)
        )["curvature"]

    def centerOfCurvatureAt(self, parameter):
        """The centre of curvature at ``parameter`` (`edgeCenterOfCurvatureAt`)."""
        point = _call(
            call="edgeCenterOfCurvatureAt",
            shape=self._handle,
            parameter=float(parameter),
        )["point"]
        return _facade().Vector(*point)

    def derivative1At(self, parameter):
        """The first derivative at ``parameter`` (`edgeDerivativeAt`, order 1)."""
        derivative = _call(
            call="edgeDerivativeAt",
            shape=self._handle,
            parameter=float(parameter),
            order=1,
        )["derivative"]
        return _facade().Vector(*derivative)

    def derivative2At(self, parameter):
        """The second derivative at ``parameter`` (`edgeDerivativeAt`, order 2)."""
        derivative = _call(
            call="edgeDerivativeAt",
            shape=self._handle,
            parameter=float(parameter),
            order=2,
        )["derivative"]
        return _facade().Vector(*derivative)

    def derivative3At(self, parameter):
        """The third derivative at ``parameter`` (`edgeDerivativeAt`, order 3)."""
        derivative = _call(
            call="edgeDerivativeAt",
            shape=self._handle,
            parameter=float(parameter),
            order=3,
        )["derivative"]
        return _facade().Vector(*derivative)

    def firstVertex(self):
        """The vertex the edge starts at (`edgeFirstVertex`)."""
        return _shape_from_handle(
            _call(call="edgeFirstVertex", shape=self._handle)["shape"]
        )

    def lastVertex(self):
        """The vertex the edge ends at (`edgeLastVertex`)."""
        return _shape_from_handle(
            _call(call="edgeLastVertex", shape=self._handle)["shape"]
        )


class Wire(Shape):
    """A topological wire (`Part.Wire`), built from edges (`makeWire`)."""

    def __init__(self, value):
        if _is_handle(value):
            Shape.__init__(self, value)
            return
        Shape.__init__(self, _call(call="makeWire", edges=_handles(value))["shape"])


class Face(Shape):
    """A topological face (`Part.Face`).

    `Face(wires, face_maker=None)` builds from boundary wires (`makeFace`, or
    `makeFaces` for `Part::FaceMakerUnified`); `Face(surface, wires)` builds on a
    standalone surface (`makeFaceOnSurface`), as upstream's `Part.Face`.
    """

    def __init__(self, value, face_maker=None):
        if _is_handle(value):
            Shape.__init__(self, value)
            return
        if isinstance(value, GeometrySurface):
            Shape.__init__(
                self,
                _call(
                    call="makeFaceOnSurface",
                    surface=value._surface,
                    wires=_handles([] if face_maker is None else face_maker),
                )["shape"],
            )
            return
        if isinstance(face_maker, str):
            call = "makeFaces" if face_maker == "Part::FaceMakerUnified" else "makeFace"
            Shape.__init__(self, _call(call=call, wires=_handles(value))["shape"])
            return
        Shape.__init__(self, _call(call="makeFace", wires=_handles(value))["shape"])

    def addWire(self, wire):
        """Attach ``wire`` as another boundary (`addWireToFace`), in place.

        Upstream's `Face.addWire` mutates the face and answers `None`; this swaps the
        wrapper's handle for the verb's result, which is the same face with the wire.
        """
        self._handle = _call(
            call="addWireToFace", shape=self._handle, wire=_handle_of(wire)
        )["shape"]
        self._mass_cache = None

    def valueAt(self, u, v):
        """The 3D point at surface parameters ``(u, v)`` (`faceValueAt`).

        Overrides the edge form (`Shape.valueAt(parameter)`), as upstream's
        `Face.valueAt` does with its two-argument signature.
        """
        point = _call(
            call="faceValueAt", shape=self._handle, u=float(u), v=float(v)
        )["point"]
        return _facade().Vector(*point)

    def normalAt(self, u, v):
        """The outward unit normal at ``(u, v)`` (`faceNormalAt`)."""
        normal = _call(
            call="faceNormalAt", shape=self._handle, u=float(u), v=float(v)
        )["normal"]
        return _facade().Vector(*normal)

    def curvatureAt(self, u, v):
        """The ``(min, max)`` principal curvatures at ``(u, v)`` (`faceCurvatureAt`)."""
        return tuple(
            _call(
                call="faceCurvatureAt", shape=self._handle, u=float(u), v=float(v)
            )["curvature"]
        )

    def derivative1At(self, u, v):
        """The first partial derivatives ``(∂P/∂u, ∂P/∂v)`` (`faceDerivativeAt`)."""
        derivatives = _call(
            call="faceDerivativeAt",
            shape=self._handle,
            u=float(u),
            v=float(v),
            order=1,
        )["derivatives"]
        return tuple(_facade().Vector(*derivative) for derivative in derivatives)

    def derivative2At(self, u, v):
        """The second partial derivatives ``(∂²P/∂u², ∂²P/∂v²)`` (`faceDerivativeAt`)."""
        derivatives = _call(
            call="faceDerivativeAt",
            shape=self._handle,
            u=float(u),
            v=float(v),
            order=2,
        )["derivatives"]
        return tuple(_facade().Vector(*derivative) for derivative in derivatives)

    def curveOnSurface(self, edge):
        """The 2-D curve ``edge`` follows in this face (`faceCurveOnSurface`).

        Answers ``(curve, first, last)``, as upstream's `Face.curveOnSurface`, or
        ``None`` when the pair has no pcurve.
        """
        payload = _call(
            call="faceCurveOnSurface",
            shape=self._handle,
            edge=_handle_of(edge),
        )["curve"]
        if payload is None:
            return None
        return (
            _Curve2d(payload),
            payload["first"],
            payload["last"],
        )

    def getUVNodes(self):
        """The ``(u, v)`` nodes of the face's triangulation (`faceUVNodes`).

        Raises when the face carries no triangulation, as upstream's
        `Face.getUVNodes` does.
        """
        return [tuple(node) for node in _call(call="faceUVNodes", shape=self._handle)["nodes"]]

    def isPartOfDomain(self, u, v):
        """Whether ``(u, v)`` lies inside the face's trimmed domain (`faceIsPartOfDomain`)."""
        return _call(
            call="faceIsPartOfDomain",
            shape=self._handle,
            u=float(u),
            v=float(v),
        )["partOfDomain"]

    def validate(self):
        """Repair the face's wires in place (`faceValidate`); answers ``None``.

        Upstream's `Face.validate` mutates the face, so the wrapper swaps in the
        repaired handle rather than answering a new shape.
        """
        self._handle = _call(call="faceValidate", shape=self._handle)["shape"]
        self._mass_cache = None


class Shell(Shape):
    """A topological shell (`Part.Shell`), built from faces (`makeShell`)."""

    def __init__(self, value):
        if _is_handle(value):
            Shape.__init__(self, value)
            return
        Shape.__init__(self, _call(call="makeShell", faces=_handles(value))["shape"])


class Solid(Shape):
    """A topological solid (`Part.Solid`), built from a closed shell (`makeSolid`)."""

    def __init__(self, value):
        if _is_handle(value):
            Shape.__init__(self, value)
            return
        Shape.__init__(self, _call(call="makeSolid", shell=_handle_of(value))["shape"])


class CompSolid(Shape):
    """A compound solid (`Part.CompSolid`), built from solids (`makeCompSolid`)."""

    def __init__(self, value):
        if _is_handle(value):
            Shape.__init__(self, value)
            return
        Shape.__init__(
            self, _call(call="makeCompSolid", solids=_handles(value))["shape"]
        )


class Compound(Shape):
    """A compound (`Part.Compound`), built from shapes (`makeCompound`)."""

    def __init__(self, value=None):
        if value is None:
            value = []
        if _is_handle(value):
            Shape.__init__(self, value)
            return
        Shape.__init__(
            self, _call(call="makeCompound", shapes=_handles(value))["shape"]
        )


#: The kind the kernel reports → the class a handle of that kind wraps. The base
#: `Shape` answers kinds it does not name (a host that predates `shapeType`).
_KINDS.update(
    {
        "Vertex": Vertex,
        "Edge": Edge,
        "Wire": Wire,
        "Face": Face,
        "Shell": Shell,
        "Solid": Solid,
        "CompSolid": CompSolid,
        "Compound": Compound,
    }
)


def makeBox(length, width, height, pnt=None, dir=None, base=None, direction=None):
    """Build a box (`makeBox`); `pnt`/`dir` place it, as upstream."""
    request = {"call": "makeBox", "length": length, "width": width, "height": height}
    return _shape_from_handle(_call(**_placed(request, pnt, dir, base, direction))["shape"])


def makeCylinder(
    radius, height, pnt=None, dir=None, angle=360, base=None, direction=None
):
    """Build a cylinder (`makeCylinder`); only a full 360° one is bound."""
    if abs(float(angle) - 360.0) > 1e-9:
        raise ValueError(
            "Part.makeCylinder: only a full 360° cylinder is bound in this build"
        )
    request = {"call": "makeCylinder", "radius": radius, "height": height}
    return _shape_from_handle(_call(**_placed(request, pnt, dir, base, direction))["shape"])


def makeSphere(radius, center=None, dir=None, angle1=-90.0, angle2=90.0, angle3=360.0):
    """Build a sphere (`makeSphere`); only a full sphere is bound.

    `dir` orients a *partial* sphere; a full one is orientation-free, so it is
    accepted and ignored.
    """
    if (
        abs(float(angle1) + 90.0) > 1e-9
        or abs(float(angle2) - 90.0) > 1e-9
        or abs(float(angle3) - 360.0) > 1e-9
    ):
        raise ValueError("Part.makeSphere: only a full sphere is bound in this build")
    request = {"call": "makeSphere", "radius": radius}
    if center is not None:
        request["center"] = _vector(center)
    return _shape_from_handle(_call(**request)["shape"])


def makeCone(
    radius1, radius2, height, pnt=None, dir=None, angle=360, base=None, direction=None
):
    """Build a (truncated) cone (`makeCone`); only a full 360° one is bound."""
    if abs(float(angle) - 360.0) > 1e-9:
        raise ValueError("Part.makeCone: only a full 360° cone is bound in this build")
    request = {
        "call": "makeCone",
        "radius1": radius1,
        "radius2": radius2,
        "height": height,
    }
    return _shape_from_handle(_call(**_placed(request, pnt, dir, base, direction))["shape"])


def makeCompound(shapes):
    """Join shapes into one compound (`makeCompound`)."""
    return _shape_from_handle(
        _call(call="makeCompound", shapes=_handles(shapes))["shape"]
    )


def makePolygon(points, closed=False):
    """Build a wire of straight segments through points (`makePolygon`)."""
    return _shape_from_handle(
        _call(
            call="makePolygon",
            points=[_vector(point) for point in points],
            closed=closed,
        )["shape"]
    )


def makeHelix(pitch, height, radius, angle=-1.0, pleft=False, pvertHeight=False):
    """Build a circular or conical helix edge (`makeHelix`).

    `angle` is the cone half-angle in degrees (negative selects a cylinder);
    `pvertHeight` picks upstream's new-style conical parameterisation.
    """
    return _shape_from_handle(
        _call(
            call="makeHelix",
            pitch=float(pitch),
            height=float(height),
            radius=float(radius),
            angle=float(angle),
            pleft=bool(pleft),
            pvertHeight=bool(pvertHeight),
        )["shape"]
    )


def makeLongHelix(pitch, height, radius, angle=-1.0, pleft=False):
    """Build a helix wire split at whole turns (`makeLongHelix`)."""
    return _shape_from_handle(
        _call(
            call="makeLongHelix",
            pitch=float(pitch),
            height=float(height),
            radius=float(radius),
            angle=float(angle),
            pleft=bool(pleft),
        )["shape"]
    )


def makeThread(pitch, depth, height, radius):
    """Build a thread solid (`makeThread`)."""
    return _shape_from_handle(
        _call(
            call="makeThread",
            pitch=float(pitch),
            depth=float(depth),
            height=float(height),
            radius=float(radius),
        )["shape"]
    )

