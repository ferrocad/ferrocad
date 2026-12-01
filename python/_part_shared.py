"""The one ``Part`` implementation over ``Part.call``.

Both Python engines install these classes as ``Part._shared`` (the same
convention ``FreeCAD._shared`` uses for documents): CPython on the desktop and
RustPython in the browser each drive the one geometry doorway,
``Part.call(request_json) -> response_json``.

The values here are the protocol's raw ones — lists for vectors, dicts for
placements — not ``Base.Vector``/``Base.Placement`` wrappers, so the module stays
dependency-free and can load before the facade. The native ``Part`` classes
remain until they are replaced (items 9–11 of ``docs/project/tasks/python-api.md``).
"""

import json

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
]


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


class Shape:
    """A B-Rep shape handle with the geometry verbs as its surface."""

    def __init__(self, handle):
        """Wrap one ``{"$": "shape", "id": N}`` handle."""
        self._handle = handle
        self._mass_cache = None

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
        """The centre of mass as ``[x, y, z]`` (`massProperties`)."""
        return self._mass()["centerOfMass"]

    @property
    def BoundBox(self):
        """The axis-aligned bounds (`boundBox`), as ``{min, max, valid}``."""
        return _call(call="boundBox", shape=self._handle)["boundBox"]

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
        """The recorded placement (`placement`), as the protocol dict.

        Upstream answers a ``Base.Placement``; returning that wrapper is
        adoption-time work, so this reports
        ``{"$": "placement", "base": [...], "rotation": [...]}`` instead.
        """
        return _call(call="placement", shape=self._handle)["placement"]

    @Placement.setter
    def Placement(self, value):
        """Place the shape (`setPlacement`); the answer's handle replaces this one."""
        self._handle = _call(
            call="setPlacement", shape=self._handle, placement=value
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
            _call(call="translate", shape=self._handle, vector=vector)["shape"]
        )

    def rotate(self, axis, angle, center=None):
        """Rotate ``angle`` degrees about ``axis`` (`rotate`)."""
        request = {
            "call": "rotate",
            "shape": self._handle,
            "axis": axis,
            "angle": angle,
        }
        if center is not None:
            request["center"] = center
        return Shape(_call(**request)["shape"])

    def tessellate(self, tolerance=0.5):
        """Mesh the shape (`tessellate`) as ``(positions, facets)``."""
        answer = _call(
            call="tessellate", shape=self._handle, tolerance=tolerance
        )
        return answer["positions"], answer["facets"]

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
            point=point,
            tolerance=tolerance,
        )["inside"]

    def distToShape(self, other):
        """The shortest distance (`distToShape`), as its raw answer."""
        return _call(
            call="distToShape", shape=self._handle, other=_handle_of(other)
        )

    def optimalBoundingBox(self):
        """The tighter oriented bounds (`optimalBoundBox`)."""
        return _call(call="optimalBoundBox", shape=self._handle)["boundBox"]

    def slice(self, direction, distance):
        """Where the shape meets a plane (`slice`), as `Shape` wires."""
        answer = _call(
            call="slice",
            shape=self._handle,
            direction=direction,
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
        """The point at ``parameter`` (`valueAt`)."""
        return _call(
            call="valueAt", shape=self._handle, parameter=parameter
        )["point"]

    def tangentAt(self, parameter):
        """The unit tangent at ``parameter`` (`tangent`)."""
        return _call(
            call="tangent", shape=self._handle, parameter=parameter
        )["tangent"]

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
        return self._payload.get("origin", self._payload.get("center"))

    @property
    def Position(self):
        """The plane origin (payload ``origin``)."""
        return self._payload.get("origin")

    @property
    def Axis(self):
        """The plane normal or surface axis (payload ``normal``/``axis``)."""
        return self._payload.get("axis", self._payload.get("normal"))

    @property
    def Center(self):
        """The cylinder/cone origin or sphere/torus centre (payload)."""
        return self._payload.get("origin", self._payload.get("center"))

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
        """The start point (payload ``start``)."""
        return self._payload.get("start")

    @property
    def EndPoint(self):
        """The end point (payload ``end``)."""
        return self._payload.get("end")

    @property
    def ParameterRange(self):
        """The bounded ``(first, last)`` range (payload ``first``/``last``)."""
        if "first" not in self._payload or "last" not in self._payload:
            return None
        return [self._payload["first"], self._payload["last"]]

    @property
    def Center(self):
        """The centre (payload ``center``)."""
        return self._payload.get("center")

    @property
    def Axis(self):
        """The plane normal (payload ``normal``)."""
        return self._payload.get("normal")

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
        """The point at ``parameter`` (`valueAt`)."""
        return _call(
            call="valueAt", shape=self._edge._handle, parameter=parameter
        )["point"]

    def tangent(self, parameter):
        """The unit tangent at ``parameter`` (`tangent`)."""
        return _call(
            call="tangent", shape=self._edge._handle, parameter=parameter
        )["tangent"]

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
        request["base"] = base
    if direction is not None:
        request["direction"] = direction
    return Shape(_call(**request)["shape"])


def makeSphere(radius, center=None):
    """Build a sphere (`makeSphere`)."""
    request = {"call": "makeSphere", "radius": radius}
    if center is not None:
        request["center"] = center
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
        request["base"] = base
    if direction is not None:
        request["direction"] = direction
    return Shape(_call(**request)["shape"])


def makeCompound(shapes):
    """Join shapes into one compound (`makeCompound`)."""
    return Shape(
        _call(call="makeCompound", shapes=_handles(shapes))["shape"]
    )


def makePolygon(points, closed=False):
    """Build a wire of straight segments through points (`makePolygon`)."""
    return Shape(
        _call(call="makePolygon", points=points, closed=closed)["shape"]
    )


def Wire(edges):
    """Join edges into one wire (`makeWire`)."""
    return Shape(_call(call="makeWire", edges=_handles(edges))["shape"])


def Face(wires):
    """Build a face from boundary wires (`makeFace`)."""
    return Shape(_call(call="makeFace", wires=_handles(wires))["shape"])
