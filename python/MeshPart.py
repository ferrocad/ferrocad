"""The `MeshPart` module, from the combined FerroCAD extension.

See ``Part.py``: ``ferrocad_combined.abi3.so`` builds ``ferrocad``, ``Part``,
``Mesh`` and ``MeshPart`` from one `.so` so they share one document registry. A host
that linked its own core must not import it (see ``_shim.py``).
"""

import sys

import _shim

if _shim.core_is_builtin():
    # See `Part.py`: a built-in core means the module is absent, not broken.
    raise ModuleNotFoundError(
        "MeshPart is not linked in this host; the combined extension would replace "
        "its built-in ferrocad core"
    )

try:
    import ferrocad_combined  # noqa: F401  publishes sys.modules["MeshPart"]
except ModuleNotFoundError as error:
    # See `Part.py`: no image, no module; a broken image still fails loudly.
    if error.name != "ferrocad_combined":
        raise
    raise ModuleNotFoundError(
        "MeshPart needs the combined ferrocad_combined extension; run ./build.sh"
    ) from error

sys.modules[__name__] = sys.modules["MeshPart"]
