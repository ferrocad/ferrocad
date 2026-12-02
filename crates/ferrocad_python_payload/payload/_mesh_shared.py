"""The one ``Mesh`` / ``MeshPart`` implementation over ``Mesh.call``.

The desktop's `ferrocad_mesh_py` and the browser's RustPython host both install this
as ``Mesh._shared`` (the same convention ``_part_shared`` uses). It drives the one
mesh doorway, ``Mesh.call(request) -> response``, whose handles are
``{"$": "mesh", "id": N}``.

`MeshPart.meshFromShape` calls the duck-typed shape's ``tessellate(linear, angular)``
and then the doorway's weld verb: the shape is a Python object (shared or native),
so this module never links `Part` or the kernel. That is the same split
`ferrocad_mesh_py` keeps on the desktop.
"""

import json
import sys

import Mesh as _MeshModule
import MeshPart as _MeshPartModule

__all__ = ["Mesh", "MeshPart", "install"]


def _call(**request):
    """Run one ``"mesh"`` request and return its ``result``."""
    dispatch = getattr(_MeshModule, "dispatch", None)
    if dispatch is not None:
        reply = dispatch(request)
    else:
        reply = json.loads(_MeshModule.call(json.dumps(request)))
    if not reply.get("ok"):
        raise ValueError(reply.get("error", "the Mesh call failed"))
    return reply.get("result")


def _is_handle(value):
    """Whether ``value`` is a protocol mesh handle."""
    return isinstance(value, dict) and value.get("$") == "mesh"


def _handle_of(value):
    """A `Mesh` as its handle; anything else passes through unchanged."""
    return value._handle if isinstance(value, Mesh) else value


def _facade():
    """The ``FreeCAD`` module the wrapped values are built from."""
    import FreeCAD

    return FreeCAD


def _point(value):
    """A point as the protocol's ``[x, y, z]`` (a `Vector` or a three-sequence)."""
    try:
        return [float(value.x), float(value.y), float(value.z)]
    except AttributeError:
        return [float(value[0]), float(value[1]), float(value[2])]


def _suffix(path):
    """The lower-case extension of a path or path-like, without the dot."""
    name = str(path)
    _, _, suffix = name.rpartition(".")
    return suffix.lower()


def _read_handle(path):
    """Read a ``.stl``/``.bms`` file into a parked mesh handle."""
    import base64

    suffix = _suffix(path)
    if suffix == "stl":
        verb = "loadsStl"
    elif suffix == "bms":
        verb = "loadsBms"
    else:
        raise ValueError("Mesh.read supports .stl and .bms, not %r" % (suffix,))
    with open(path, "rb") as handle:
        data = base64.b64encode(handle.read()).decode("ascii")
    return _call(call=verb, data=data)["mesh"]


def _placement(value):
    """A ``FreeCAD.Placement`` or the protocol dict as a placement value."""
    if isinstance(value, dict):
        if value.get("$") == "placement":
            return value
    else:
        try:
            base = _point(value.Base)
            x, y, z, w = value.Rotation.Q
        except (AttributeError, TypeError, ValueError):
            pass
        else:
            return {
                "$": "placement",
                "base": base,
                "rotation": [float(w), float(x), float(y), float(z)],
            }
    raise TypeError("expected a Placement or a {$: placement, ...} dict, not %r" % (value,))


def _tessellation(shape, linear, angular):
    """A shape's ``(points, facets)`` as protocol lists.

    The shape is called from Python, so a native `Part.Shape` and the shared one are
    both accepted; the doorway's weld verb makes the result independent of which
    tessellation form they return.
    """
    points, facets = shape.tessellate(linear, angular)
    return (
        [_point(point) for point in points],
        [[int(facet[0]), int(facet[1]), int(facet[2])] for facet in facets],
    )


class Mesh:
    """A triangle-mesh handle with the mesh surface a workbench edits."""

    def __init__(self, value=None, facets=None):
        """``Mesh()``, ``Mesh(handle)``, ``Mesh(shape)`` or ``Mesh(points, facets)``."""
        if facets is not None:
            # The upstream constructor form: points and index triples.
            self._handle = _call(
                call="fromFacets",
                points=[_point(point) for point in value],
                facets=[[int(index) for index in facet] for facet in facets],
            )["mesh"]
        elif value is None:
            self._handle = _call(call="empty")["mesh"]
        elif _is_handle(value):
            self._handle = value
        elif isinstance(value, str) or hasattr(value, "__fspath__"):
            # Upstream's `Mesh.Mesh(path)` reads a `.stl`/`.bms` file.
            self._handle = _read_handle(value)
        else:
            # The bridge returns a live `Mesh`; take its handle and disarm the
            # temporary, or its `__del__` would release the handle this object now
            # owns.
            built = MeshPart.meshFromShape(value)
            self._handle = built._handle
            built._handle = None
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
        """Wrap a protocol handle (the native host's read path)."""
        return cls._wrap(handle)

    def __del__(self, _release=getattr(_MeshModule, "_release", None)):
        """Release the handle through the binding's integer hook.

        Captured as a default argument: a finalizer runs at interpreter teardown too,
        when building a JSON request would be both slow and fragile.
        """
        handle = self.__dict__.get("_handle")
        if _release is not None and handle:
            self._handle = None
            _release(handle["id"])

    def __repr__(self):
        return "<Mesh id=%s>" % self._handle.get("id")

    @property
    def Points(self):
        """The mesh points, as ``FreeCAD.Vector``."""
        points = _call(call="points", mesh=self._handle)["points"]
        return [_facade().Vector(*point) for point in points]

    @property
    def Facets(self):
        """The facet index triples."""
        return [tuple(facet) for facet in _call(call="facets", mesh=self._handle)["facets"]]

    @property
    def Area(self):
        """The surface area."""
        return _call(call="area", mesh=self._handle)["area"]

    @property
    def Volume(self):
        """The enclosed volume (zero for an open mesh)."""
        return _call(call="volume", mesh=self._handle)["volume"]

    @property
    def BoundBox(self):
        """The axis-aligned bounds as ``FreeCAD.BoundBox``."""
        box = _call(call="boundBox", mesh=self._handle)["boundBox"]
        lower, upper = box["min"], box["max"]
        return _facade().BoundBox(
            lower[0], lower[1], lower[2], upper[0], upper[1], upper[2]
        )

    def countPoints(self):
        """The number of points."""
        return _call(call="countPoints", mesh=self._handle)["count"]

    @property
    def CountPoints(self):
        """The number of points, the upstream attribute form."""
        return self.countPoints()

    def countFacets(self):
        """The number of facets."""
        return _call(call="countFacets", mesh=self._handle)["count"]

    @property
    def CountFacets(self):
        """The number of facets, the upstream attribute form."""
        return self.countFacets()

    def isSolid(self):
        """Whether the mesh is closed and consistently oriented."""
        return _call(call="isSolid", mesh=self._handle)["solid"]

    def isValid(self):
        """Whether the mesh passes the kernel's validity check."""
        return _call(call="isValid", mesh=self._handle)["valid"]

    def _replace(self, answer):
        """Adopt the handle a copy-on-write verb answered.

        A handle's payload is shared, so an edit parks a new mesh and this wrapper
        swaps its handle — the same rule the shape transforms follow.
        """
        self._handle = answer["mesh"]
        self._mass_cache = None

    def harmonizeNormals(self):
        """Orient the facet normals consistently (`harmonizeNormals`)."""
        self._replace(_call(call="harmonizeNormals", mesh=self._handle))

    def decimate(self, tolerance, reduction=0.0):
        """Reduce the facet count within `tolerance` (`decimate`)."""
        self._replace(
            _call(
                call="decimate",
                mesh=self._handle,
                tolerance=float(tolerance),
                reduction=float(reduction),
            )
        )

    def removeDuplicatedPoints(self):
        """Merge coincident points (`removeDuplicatedPoints`)."""
        self._replace(_call(call="removeDuplicatedPoints", mesh=self._handle))

    def removeDuplicatedFacets(self):
        """Drop repeated facets (`removeDuplicatedFacets`)."""
        self._replace(_call(call="removeDuplicatedFacets", mesh=self._handle))

    def fixDegenerations(self, epsilon=0.0):
        """Remove zero-area facets (`fixDegenerations`)."""
        self._replace(
            _call(
                call="fixDegenerations",
                mesh=self._handle,
                epsilon=float(epsilon),
            )
        )

    def copy(self):
        """An independent copy (`copy`)."""
        return Mesh._from_handle(_call(call="copy", mesh=self._handle)["mesh"])

    @property
    def Placement(self):
        """The mesh's placement as ``FreeCAD.Placement``."""
        payload = _call(call="placement", mesh=self._handle)["placement"]
        facade = _facade()
        w, x, y, z = payload["rotation"]
        return facade.Placement(
            facade.Vector(*payload["base"]), facade.Rotation(x, y, z, w)
        )

    @Placement.setter
    def Placement(self, value):
        """Place the mesh (`setPlacement`); the answer's handle replaces this one."""
        self._handle = _call(
            call="setPlacement", mesh=self._handle, placement=_placement(value)
        )["mesh"]

    def countSegments(self):
        """The number of facet groups, one per tessellated face."""
        return _call(call="countSegments", mesh=self._handle)["count"]

    @property
    def CountSegments(self):
        """The segment count, the upstream attribute form."""
        return self.countSegments()

    def getSegment(self, index):
        """One facet group's facet indices (`getSegment`)."""
        return list(
            _call(call="getSegment", mesh=self._handle, index=int(index))["facets"]
        )

    def hasNonManifolds(self):
        """Whether an edge is shared by more than two facets."""
        return _call(call="hasNonManifolds", mesh=self._handle)["flag"]

    def hasNonUniformOrientedFacets(self):
        """Whether neighbouring facets disagree about which side is out."""
        return _call(call="hasNonUniformOrientedFacets", mesh=self._handle)["flag"]

    def hasSelfIntersections(self):
        """Whether two facets cross each other."""
        return _call(call="hasSelfIntersections", mesh=self._handle)["flag"]

    def countComponents(self):
        """The number of connected components over shared points."""
        return _call(call="countComponents", mesh=self._handle)["count"]

    def getSeparateComponents(self):
        """One `Mesh` per connected component."""
        return [
            Mesh._from_handle(handle)
            for handle in _call(call="separateComponents", mesh=self._handle)["meshes"]
        ]

    def getPlanarSegments(self, deviation, minFacets=0):
        """Groups of adjacent coplanar facets within `deviation`."""
        return _call(
            call="planarSegments",
            mesh=self._handle,
            deviation=float(deviation),
            minFacets=int(minFacets),
        )["segments"]

    def getSelfIntersections(self):
        """Intersecting facet pairs as `(first, second, point, point)`."""
        facade = _facade()
        return [
            (
                entry["first"],
                entry["second"],
                facade.Vector(*entry["points"][0]),
                facade.Vector(*entry["points"][1]),
            )
            for entry in _call(call="getSelfIntersections", mesh=self._handle)[
                "intersections"
            ]
        ]

    def write(self, filename):
        """Write the mesh as binary ``.stl`` or FreeCAD ``.bms`` (`Mesh.write`).

        A host without a filesystem raises ``OSError`` and points at the byte verb.
        """
        import base64

        suffix = _suffix(filename)
        if suffix == "stl":
            verb = "dumpsStl"
        elif suffix == "bms":
            verb = "dumpsBms"
        else:
            raise ValueError("Mesh.write supports .stl and .bms, not %r" % (suffix,))
        data = base64.b64decode(_call(call=verb, mesh=self._handle)["data"])
        stream = getattr(filename, "write", None)
        if stream is not None:
            stream(data)
            return
        try:
            with open(filename, "wb") as handle:
                handle.write(data)
        except OSError as error:
            raise OSError(
                "Mesh.write needs a filesystem path; this host has none. "
                "Use the %s verb instead." % (verb,)
            ) from error

    @staticmethod
    def read(filename):
        """Read a ``.stl``/``.bms`` file into a new mesh (`Mesh.read`)."""
        return Mesh(_read_handle(filename))

    @property
    def Topology(self):
        """The point list and facet triples, as upstream's `Topology`."""
        return (self.Points, self.Facets)

    def __len__(self):
        """The facet count, as upstream's `len(mesh)`."""
        return self.countFacets()


class MeshPart:
    """The Part → Mesh bridge, over the mesh doorway.

    The shape is a Python object: `tessellate` is called here, and the doorway only
    welds the triangles. So this module links neither `Part` nor the kernel.
    """

    @staticmethod
    def meshFromShape(
        Shape,
        LinearDeflection=0.5,
        AngularDeflection=0.5,
        Relative=False,
        Segments=False,
    ):
        """``MeshPart.meshFromShape(Shape, …)`` → the welded `Mesh`."""
        del Relative
        if Segments:
            faces = getattr(Shape, "Faces", None)
            if faces is None:
                parts = [_tessellation(Shape, LinearDeflection, AngularDeflection)]
            else:
                parts = [
                    _tessellation(face, LinearDeflection, AngularDeflection)
                    for face in faces
                ]
            handle = _call(
                call="fromSegmentedTessellation",
                parts=[
                    {"points": points, "facets": facets} for points, facets in parts
                ],
            )["mesh"]
        else:
            points, facets = _tessellation(Shape, LinearDeflection, AngularDeflection)
            handle = _call(
                call="fromTessellation", points=points, facets=facets
            )["mesh"]
        return Mesh._from_handle(handle)


def install(module):
    """Attach the shared classes to ``module`` (a host's ``Mesh``).

    A name the module already defines is left alone, so the desktop's native
    ``Mesh.Mesh`` wins while it exists; the browser's module has none, so it fills in
    from here. `MeshPart` is installed beside it when the host exposes that module.
    """
    module._shared = sys.modules[__name__]
    if not hasattr(module, "Mesh"):
        setattr(module, "Mesh", Mesh)
    registrar = getattr(module, "_register_handle", None)
    if registrar is not None:
        registrar("mesh", Mesh)

    mesh_part = sys.modules.get("MeshPart")
    if mesh_part is not None:
        mesh_part._shared = sys.modules[__name__]
        if not hasattr(mesh_part, "meshFromShape"):
            setattr(mesh_part, "meshFromShape", MeshPart.meshFromShape)

    # A `obj.Mesh` read is a `{"$": "mesh"}` handle at the protocol; the facade wraps
    # it in this class, so the tag has to be registered with it. `FreeCAD` is imported
    # here rather than at module scope: the installers run after the host's sys.path is
    # ready, and the facade never imports a workbench.
    try:
        import FreeCAD as _fc
    except ImportError:
        _fc = None
    register_wrapper = getattr(_fc, "register_value_wrapper", None)
    if register_wrapper is not None:
        register_wrapper("mesh", Mesh)
