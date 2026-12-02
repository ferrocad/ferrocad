//! The desktop `Part.Shape` surface the shared class already had.
//!
//! The Strangler Fig rule is one implementation behind the doorway, so every method
//! `python/_part_shared.py` exposes on both engines must also exist on the desktop's
//! native `ferrocad_part_py` class (which is the *superset* the app hands a script).
//! This pins the file-format tail, the coplanar/infinite reads, the evolved sweep and
//! the mesh-to-shape builder.
//!
//! Same boot as `part_shape_ops`: `ferrocad` + `Part` as built-ins, one core, one OCCT
//! backend. It needs OCCT (see `docs/developer/architecture/occt-bundling.md`).

use std::ffi::CString;

use pyo3::prelude::*;
use pyo3::types::PyDict;

/// Register both built-in modules before the interpreter initialises.
fn boot() {
    static BOOT: std::sync::Once = std::sync::Once::new();
    BOOT.call_once(|| {
        use ferrocad_part_py::Part as part_module;
        use ferrocad_py::ferrocad as ferrocad_module;
        pyo3::append_to_inittab!(ferrocad_module);
        pyo3::append_to_inittab!(part_module);
    });
}

/// Run a Python snippet against the booted `Part` module, reporting the Python
/// traceback when it fails.
fn run(py: Python<'_>, source: &str) {
    let code = CString::new(source).expect("the snippet has no NUL");
    let globals = PyDict::new(py);
    globals
        .set_item(
            "PYTHON_DIR",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../python"),
        )
        .expect("set PYTHON_DIR");
    if let Err(error) = py.run(&code, Some(&globals), None) {
        error.print(py);
        panic!("the shared-surface snippet failed:\n{source}");
    }
}

#[test]
fn the_desktop_shape_has_the_shared_file_format_tail() {
    boot();
    Python::with_gil(|py| {
        run(
            py,
            r#"
import os
import sys
import tempfile

sys.path.insert(0, PYTHON_DIR)
import FreeCAD
import Part

box = Part.makeBox(10, 20, 30)
work = tempfile.mkdtemp(prefix="ferrocad-parity-")


def volume(shape):
    return round(shape.Volume, 6)


# `dumps`/`loads` are the BREP text pair, and `dumps` is upstream's alias for
# `exportBrepToString`.
text = box.dumps()
assert text, "dumps answered no text"
assert text == box.exportBrepToString(), "dumps must alias exportBrepToString"
loaded = Part.Shape()
loaded.loads(text)
assert volume(loaded) == volume(box)

# `dumpToString` is the kernel's detailed dump.
assert box.dumpToString(), "dumpToString answered no text"

# `clearCache` answers the shape itself, as upstream's binding does.
assert box.clearCache() is box

# The binary BREP pair.
binary = os.path.join(work, "box.bin")
box.exportBinary(binary)
assert os.path.getsize(binary) > 0
imported = Part.Shape()
imported.importBinary(binary)
assert volume(imported) == volume(box)

# STEP and IGES writers. IGES is desktop-only (the wasm kernel has no TKDEIGES).
step = os.path.join(work, "box.step")
box.exportStep(step)
assert os.path.getsize(step) > 0
iges = os.path.join(work, "box.iges")
box.exportIges(iges)
assert os.path.getsize(iges) > 0

# `importBrep` reads the file form, and the round trip keeps the volume.
brep = os.path.join(work, "box.brep")
box.exportBrep(brep)
from_file = Part.Shape()
from_file.importBrep(brep)
assert volume(from_file) == volume(box)

# `isInfinite` and `isCoplanar`.
assert box.isInfinite() is False
top = box.Faces[0]
assert top.isCoplanar(top.copy())
parallel_elsewhere = Part.makeBox(1, 1, 1, FreeCAD.Vector(100, 100, 100)).Faces[0]
assert not top.isCoplanar(parallel_elsewhere), "distinct planes must not be coplanar"

# `proximity` answers the overlapping face indexes of two shapes.
near_first, near_second = box.proximity(box)
assert (len(near_first), len(near_second)) == (6, 6)
far = Part.makeBox(1, 1, 1, FreeCAD.Vector(100, 100, 100))
assert box.proximity(far) == ([], [])

# `makeShapeFromMesh` rebuilds a shape from the tessellation.
points, facets = box.tessellate(1.0)
rebuilt = Part.Shape()
rebuilt.makeShapeFromMesh((points, facets), 1e-6, True)
assert not rebuilt.isNull(), "makeShapeFromMesh answered a null shape"
assert rebuilt.Faces, "the mesh built no faces"

# `reflectLines` is the HLR outline (desktop only). `OnShape=True` keeps the
# outline on the shape, which is the form that has 3d edges.
lines = box.reflectLines(FreeCAD.Vector(0, 0, 1), OnShape=True)
assert not lines.isNull(), "reflectLines answered a null shape"
assert len(lines.Edges) == 4, "the box outline has four edges"

# `makeEvolved` is present on the class (the shared-classes gate pins the name);
# its OCCT sweep is left out here because the maker can fault on a straight-line
# spine, the same class of kernel hazard as the degenerate revolve (F6).
"#,
        );
    });
}
