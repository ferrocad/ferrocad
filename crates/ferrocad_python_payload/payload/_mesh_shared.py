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
    """A triangle-mesh handle with the read-only mesh surface."""

    def __init__(self, value=None):
        """``Mesh()`` (empty), ``Mesh(handle)`` or ``Mesh(shape)``."""
        if value is None:
            self._handle = _call(call="empty")["mesh"]
        elif _is_handle(value):
            self._handle = value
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
