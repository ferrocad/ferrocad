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
answers the display mesh as plain lists. The native ``Part`` classes remain
until they are replaced (items 9–11 of ``docs/project/tasks/python-api.md``).
"""

import json
import sys

import Part

__all__ = [
    "Shape",
    "Surface",
    "Curve",
    "makeBox",
    "makeCylinder",
    "makeSphere",
    "makeCone",
    "makeCompound",
    "makePolygon",
    "Wire",
    "Face",
    "install",
]


def install(module):
    """Attach the shared class set to ``module`` (a host's ``Part``).

    The host registers this module as ``sys.modules['Part._shared']``; this sets
    ``module._shared``. A name the module already defines is left alone: during the
    migration the native ``Shape``/``Surface``/``Curve`` are still there, and overwriting
    one would make ``isinstance(face.Surface, Part.Surface)`` answer about a different
    class from the objects the native accessors return. When the native classes go, the
    names fill in from here and no script has to change.
    """
    module._shared = sys.modules[__name__]
    for class_name in ("Shape", "Surface", "Curve"):
        if not hasattr(module, class_name):
            setattr(module, class_name, globals()[class_name])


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


def _facade():
    """The ``FreeCAD`` module the wrapped values are built from."""
    import FreeCAD

    return FreeCAD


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


class Shape:
    """A B-Rep shape handle with the geometry verbs as its surface."""

    def __init__(self, handle):
        self._handle = handle
        self._mass_cache = None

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
        return [Shape(handle) for handle in answer["shapes"]]

    @property
    def Volume(self):
        """The enclosed volume (`massProperties`)."""
        return self._mass()["volume"]

    @property
    def Area(self):
        """The surface area (`massProperties`)."""
        return self._mass()["area"]

    @property
    def CenterOfMass(self):
        """The centre of mass (`massProperties`) as ``FreeCAD.Vector``."""
        return _facade().Vector(*self._mass()["centerOfMass"])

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

    def cut(self, tool):
        """Remove ``tool`` from this shape (`cut`)."""
        return Shape(
            _call(call="cut", shape=self._handle, tool=_handle_of(tool))["shape"]
        )

    def fuse(self, tool):
        """Union this shape with ``tool`` (`fuse`)."""
        return Shape(
            _call(call="fuse", shape=self._handle, tool=_handle_of(tool))["shape"]
        )

    def common(self, tool):
        """The intersection with ``tool`` (`common`)."""
        return Shape(
            _call(call="common", shape=self._handle, tool=_handle_of(tool))["shape"]
        )

    def translate(self, vector):
        """Move by ``vector`` (`translate`); answers a new shape."""
        return Shape(
            _call(
                call="translate", shape=self._handle, vector=_vector(vector)
            )["shape"]
        )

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
        return Shape(_call(**request)["shape"])

    def tessellate(self, tolerance=0.5):
        """Mesh the shape (`tessellate`) as ``(positions, facets)``.

        The display mesh stays plain lists: wrapping a large point set in
        ``FreeCAD.Vector`` objects would cost more than it is worth.
        """
        answer = _call(
            call="tessellate", shape=self._handle, tolerance=tolerance
        )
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
        return [Shape(handle) for handle in answer["shapes"]]

    def section(self, other):
        """The common section with ``other`` (`section`)."""
        return Shape(
            _call(call="section", shape=self._handle, other=_handle_of(other))[
                "shape"
            ]
        )

    def project(self, tools):
        """Project onto ``tools`` (`project`)."""
        return Shape(
            _call(call="project", shape=self._handle, tools=_handles(tools))[
                "shape"
            ]
        )

    def generalTransform(self, matrix):
        """Apply ``matrix`` (`generalTransform`)."""
        return Shape(
            _call(
                call="generalTransform", shape=self._handle, matrix=matrix
            )["shape"]
        )

    def copy(self):
        """A copy of the shape (`copyShape`)."""
        return Shape(_call(call="copyShape", shape=self._handle)["shape"])

    def cleaned(self):
        """Unify redundant edges (`clean`)."""
        return Shape(_call(call="clean", shape=self._handle)["shape"])

    def removeSplitter(self):
        """Remove splitter edges (`refine`)."""
        return Shape(_call(call="refine", shape=self._handle)["shape"])

    def reversed(self):
        """The same geometry, reversed (`reversed`)."""
        return Shape(_call(call="reversed", shape=self._handle)["shape"])

    def withOrientation(self, orientation):
        """The same geometry with ``orientation`` (`withOrientation`)."""
        return Shape(
            _call(
                call="withOrientation",
                shape=self._handle,
                orientation=orientation,
            )["shape"]
        )

    def complement(self):
        """The complement of the shape (`complement`)."""
        return Shape(_call(call="complement", shape=self._handle)["shape"])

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


class Surface:
    """A face's backing surface, over the ``surface`` payload."""

    def __init__(self, face, payload):
        """Wrap ``payload``; ``face`` answers the lazy `TypeId`."""
        self._face = face
        self._payload = payload

    def __repr__(self):
        """Show the kind, or a plain surface when the type is unknown."""
        return "<%s object>" % (self.TypeId or "Surface")

    @property
    def TypeId(self):
        """The registered type name (`surfaceType`)."""
        return _call(call="surfaceType", shape=self._face._handle)["surfaceType"]

    @property
    def Location(self):
        """The plane origin or curved centre (payload ``origin``/``center``)."""
        value = self._payload.get("origin", self._payload.get("center"))
        return None if value is None else _facade().Vector(*value)

    @property
    def Position(self):
        """The plane origin (payload ``origin``)."""
        value = self._payload.get("origin")
        return None if value is None else _facade().Vector(*value)

    @property
    def Axis(self):
        """The plane normal or surface axis (payload ``normal``/``axis``)."""
        value = self._payload.get("axis", self._payload.get("normal"))
        return None if value is None else _facade().Vector(*value)

    @property
    def Center(self):
        """The cylinder/cone origin or sphere/torus centre (payload)."""
        value = self._payload.get("origin", self._payload.get("center"))
        return None if value is None else _facade().Vector(*value)

    @property
    def Radius(self):
        """The radius (payload ``radius``), or ``None`` for a kind without one."""
        return self._payload.get("radius")

    @property
    def SemiAngle(self):
        """A cone's semi-angle (payload ``semiAngle``)."""
        return self._payload.get("semiAngle")

    @property
    def MajorRadius(self):
        """A torus's major radius (payload ``majorRadius``)."""
        return self._payload.get("majorRadius")

    @property
    def MinorRadius(self):
        """A torus's minor radius (payload ``minorRadius``)."""
        return self._payload.get("minorRadius")


class Curve:
    """An edge's analytic curve, over the ``curve`` payload."""

    def __init__(self, edge, payload):
        """Wrap ``payload``; ``edge`` answers the evaluator verbs."""
        self._edge = edge
        self._payload = payload

    def __repr__(self):
        """Show the kind, or a plain curve when the type is unknown."""
        return "<%s object>" % (self.TypeId or "Curve")

    @property
    def TypeId(self):
        """The registered curve type (payload ``type``)."""
        return self._payload.get("type")

    @property
    def StartPoint(self):
        """The start point (payload ``start``) as ``FreeCAD.Vector``."""
        value = self._payload.get("start")
        return None if value is None else _facade().Vector(*value)

    @property
    def EndPoint(self):
        """The end point (payload ``end``) as ``FreeCAD.Vector``."""
        value = self._payload.get("end")
        return None if value is None else _facade().Vector(*value)

    @property
    def ParameterRange(self):
        """The bounded ``(first, last)`` range (payload ``first``/``last``)."""
        if "first" not in self._payload or "last" not in self._payload:
            return None
        return [self._payload["first"], self._payload["last"]]

    @property
    def Center(self):
        """The centre (payload ``center``) as ``FreeCAD.Vector``."""
        value = self._payload.get("center")
        return None if value is None else _facade().Vector(*value)

    @property
    def Axis(self):
        """The plane normal (payload ``normal``) as ``FreeCAD.Vector``."""
        value = self._payload.get("normal")
        return None if value is None else _facade().Vector(*value)

    @property
    def Radius(self):
        """A circle's radius (payload ``radius``)."""
        return self._payload.get("radius")

    @property
    def MajorRadius(self):
        """An ellipse's major radius (payload ``majorRadius``)."""
        return self._payload.get("majorRadius")

    @property
    def MinorRadius(self):
        """An ellipse's minor radius (payload ``minorRadius``)."""
        return self._payload.get("minorRadius")

    def value(self, parameter):
        """The point at ``parameter`` (`valueAt`) as ``FreeCAD.Vector``."""
        point = _call(
            call="valueAt", shape=self._edge._handle, parameter=parameter
        )["point"]
        return _facade().Vector(*point)

    def tangent(self, parameter):
        """The unit tangent at ``parameter`` (`tangent`) as ``FreeCAD.Vector``."""
        tangent = _call(
            call="tangent", shape=self._edge._handle, parameter=parameter
        )["tangent"]
        return _facade().Vector(*tangent)

    def isClosed(self):
        """Whether the curve ends where it starts (`isClosed`)."""
        return _call(call="isClosed", shape=self._edge._handle)["closed"]


def makeBox(length, width, height):
    """Build a box (`makeBox`)."""
    return Shape(
        _call(call="makeBox", length=length, width=width, height=height)["shape"]
    )


def makeCylinder(radius, height, base=None, direction=None):
    """Build a cylinder (`makeCylinder`)."""
    request = {"call": "makeCylinder", "radius": radius, "height": height}
    if base is not None:
        request["base"] = _vector(base)
    if direction is not None:
        request["direction"] = _vector(direction)
    return Shape(_call(**request)["shape"])


def makeSphere(radius, center=None):
    """Build a sphere (`makeSphere`)."""
    request = {"call": "makeSphere", "radius": radius}
    if center is not None:
        request["center"] = _vector(center)
    return Shape(_call(**request)["shape"])


def makeCone(radius1, radius2, height, base=None, direction=None):
    """Build a (truncated) cone (`makeCone`)."""
    request = {
        "call": "makeCone",
        "radius1": radius1,
        "radius2": radius2,
        "height": height,
    }
    if base is not None:
        request["base"] = _vector(base)
    if direction is not None:
        request["direction"] = _vector(direction)
    return Shape(_call(**request)["shape"])


def makeCompound(shapes):
    """Join shapes into one compound (`makeCompound`)."""
    return Shape(
        _call(call="makeCompound", shapes=_handles(shapes))["shape"]
    )


def makePolygon(points, closed=False):
    """Build a wire of straight segments through points (`makePolygon`)."""
    return Shape(
        _call(
            call="makePolygon",
            points=[_vector(point) for point in points],
            closed=closed,
        )["shape"]
    )


def Wire(edges):
    """Join edges into one wire (`makeWire`)."""
    return Shape(_call(call="makeWire", edges=_handles(edges))["shape"])


def Face(wires):
    """Build a face from boundary wires (`makeFace`)."""
    return Shape(_call(call="makeFace", wires=_handles(wires))["shape"])
