//! A shared `Part._shared.Shape` crosses into the native desktop API.
//!
//! The shared class is the only `Part` class on the browser; on the desktop it coexists
//! with `ferrocad_part_py`'s native classes during the migration. The input bridge makes
//! a native entry point accept either: `Part.Shape(shared)`, the shape-taking free
//! functions, and a document `Shape` write all resolve the shared handle to the same
//! kernel geometry. This is the desktop half of "one class, two engines" — no verb is
//! duplicated, and the typed API keeps working on the shared handle.

use std::ffi::CString;

use pyo3::prelude::*;
use pyo3::types::PyDict;

fn boot() {
    static BOOT: std::sync::Once = std::sync::Once::new();
    BOOT.call_once(|| {
        use ferrocad_part_py::Part as part_module;
        use ferrocad_py::ferrocad as ferrocad_module;
        pyo3::append_to_inittab!(ferrocad_module);
        pyo3::append_to_inittab!(part_module);
        pyo3::prepare_freethreaded_python();
    });
}

#[test]
fn a_shared_handle_crosses_into_the_native_api() {
    boot();
    Python::with_gil(|py| {
        let globals = PyDict::new(py);
        globals
            .set_item(
                "PYTHON_DIR",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../python"),
            )
            .expect("set PYTHON_DIR");
        // A desktop boot installs `Part._shared`; this harness models it.
        let source = CString::new(
            r#"
import sys
sys.path.insert(0, PYTHON_DIR)
import _part_shared
import Part
import FreeCAD
Part._shared = _part_shared

shared = Part._shared.makeBox(10.0, 10.0, 10.0)
smaller = Part._shared.makeBox(2.0, 2.0, 2.0)

lines = []

# 1. `Part.Shape(shared)` re-wraps the handle in the native class.
native = Part.Shape(shared)
lines.append("%s %s %s" % (isinstance(native, Part.Shape), native.ShapeType, round(native.Volume, 3)))

# 2. `Shape.mesh(binary=True)` on the lifted shape is the handle's typed mesh: the
#    display path keeps working when the shape came from the shared class.
binary = native.mesh(0.5, 0.5, True)
direct = Part._mesh_binary(shared, 0.5, 0.5)
lines.append(str(binary["positions"] == direct["positions"] and binary["triangles"] == direct["triangles"]))

# 3. A native free function that takes a shape accepts a shared handle.
facets = Part.getFacets(shared)
lines.append(str(len(facets) > 0))

# 4. A compound built from shared handles resolves each of them.
compound = Part.makeCompound([shared, smaller])
lines.append("%s %s %s" % (compound.ShapeType, len(compound.Solids), round(compound.Volume, 3)))

# 5. `Part.show` stores the shared geometry in a document object.
shown = Part.show(shared, "FromShared")
lines.append("%s %s" % (shown.Shape.ShapeType, round(shown.Shape.Volume, 3)))

# 6. `obj.Shape = shared` stores it too, rather than leaving the property unset.
shown.Shape = smaller
lines.append(str(round(shown.Shape.Volume, 3)))

OUTPUT = "\n".join(lines)
"#,
        )
        .expect("the snippet has no NUL");
        if let Err(error) = py.run(&source, Some(&globals), None) {
            error.print(py);
            panic!("the shared-handle interop failed");
        }
        let output: String = globals
            .get_item("OUTPUT")
            .expect("OUTPUT is set")
            .expect("OUTPUT is present")
            .extract()
            .expect("OUTPUT is a string");
        assert_eq!(
            output,
            "True Solid 1000.0\nTrue\nTrue\nCompound 2 1008.0\nSolid 1000.0\n8.0",
            "a shared handle must cross into every native shape entry point"
        );
    });
}
