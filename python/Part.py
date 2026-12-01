"""The `Part` module, from the combined FerroCAD extension.

`ferrocad_combined.abi3.so` links `ferrocad`, `Part`, `Mesh` and `MeshPart` into one
extension, so they share a single document registry and a single geometry core.
Its module init publishes the four real module objects in ``sys.modules``; this
file only makes a plain ``import Part`` reach the published ``Part``.

Separate ``Part.abi3.so`` builds cannot share that registry (each extension links
its own core), so this shim is the supported host-interpreter entry point. The app
binaries register the same four modules as built-ins and never reach this file. A
host that linked only the core (a shell test harness) gets the ``ImportError``: it
must not have its built-in replaced by this extension's second core.
"""

import sys

import _shim

if _shim.core_is_builtin():
    raise ImportError(
        "Part is not linked in this host; the combined extension would replace its "
        "built-in ferrocad core"
    )

try:
    import ferrocad_combined  # noqa: F401  publishes sys.modules["Part"]
except ImportError as error:  # pragma: no cover - depends on the build
    raise ImportError(
        "Part needs the combined ferrocad_combined extension; run ./build.sh"
    ) from error

# The one `Part` class set over the geometry doorway, as the app's boot and the
# browser both install it. A tree that does not carry it keeps the native classes.
try:
    import _part_shared

    sys.modules["Part"]._shared = _part_shared
    sys.modules["Part._shared"] = _part_shared
except ImportError:  # pragma: no cover - a reduced tree
    pass

sys.modules[__name__] = sys.modules["Part"]
