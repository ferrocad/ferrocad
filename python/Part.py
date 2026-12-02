"""The `Part` module, from the combined FerroCAD extension.

`ferrocad_combined.abi3.so` links `ferrocad`, `Part`, `Mesh` and `MeshPart` into one
extension, so they share a single document registry and a single geometry core.
Its module init publishes the four real module objects in ``sys.modules``; this
file only makes a plain ``import Part`` reach the published ``Part``.

Separate ``Part.abi3.so`` builds cannot share that registry (each extension links
its own core), so this shim is the supported host-interpreter entry point. The app
binaries register the same four modules as built-ins and never reach this file. A
host that linked only the core (a shell test harness) has no ``Part`` at all, so it
gets a ``ModuleNotFoundError``: it must not have its built-in replaced by this
extension's second core, and a boot treats the module as the absent workbench it is.
"""

import sys

import _shim

if _shim.core_is_builtin():
    # `ModuleNotFoundError` on purpose: this host's core is built in, so `Part` is not
    # an importable module here. A boot skips a missing workbench; a plain `ImportError`
    # would read as the packaging failure below and abort the boot.
    raise ModuleNotFoundError(
        "Part is not linked in this host; the combined extension would replace its "
        "built-in ferrocad core"
    )

try:
    import ferrocad_combined  # noqa: F401  publishes sys.modules["Part"]
except ModuleNotFoundError as error:
    # Only the absent image is the absent workbench. An image that is present but cannot
    # load (a missing dependency, a bad build) is a real failure and stays an ImportError.
    if error.name != "ferrocad_combined":
        raise
    raise ModuleNotFoundError(
        "Part needs the combined ferrocad_combined extension; run ./build.sh"
    ) from error

# The one `Part` class set over the geometry doorway, as the app's boot and the
# browser both install it. A tree that does not carry it keeps the native classes.
try:
    import _part_shared

    sys.modules["Part._shared"] = _part_shared
    _part_shared.install(sys.modules["Part"])
except ImportError:  # pragma: no cover - a reduced tree
    pass

sys.modules[__name__] = sys.modules["Part"]
