//! The typed binary mesh hook answers the native arrays for a shared shape.
//!
//! `Part._shared.Shape` holds a doorway handle, so the shared class cannot call the
//! native `Shape.mesh`. `Part._mesh_binary` is the bypass: it resolves the handle to the
//! property behind it and reuses that property's tessellation memo. The test pins the
//! contract a display path relies on — the same bytes, from either class, for the same
//! deflection.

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
fn the_typed_mesh_matches_the_native_mesh_for_a_shared_shape() {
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

native = Part.makeBox(10.0, 10.0, 10.0)
shared = Part._shared.makeBox(10.0, 10.0, 10.0)

native_mesh = native.mesh(0.5, 0.5, True)
hook_mesh = Part._mesh_binary(shared, 0.5, 0.5)
class_mesh = shared.mesh(0.5, 0.5, True)

# A placed shape goes through the property's placement path: the doorway bakes the move
# into the handle, the native class resolves it from its own placement, and the bytes
# still have to agree.
moved_native = native.translate(FreeCAD.Vector(0.0, 0.0, 10.0)).rotate(
    FreeCAD.Vector(0.0, 0.0, 0.0), FreeCAD.Vector(0.0, 0.0, 1.0), 30.0
)
moved_shared = shared.translate(FreeCAD.Vector(0.0, 0.0, 10.0)).rotate(
    FreeCAD.Vector(0.0, 0.0, 0.0), FreeCAD.Vector(0.0, 0.0, 1.0), 30.0
)
moved_native_mesh = moved_native.mesh(0.5, 0.5, True)
moved_hook_mesh = Part._mesh_binary(moved_shared, 0.5, 0.5)

OUTPUT = "%s %s %s %s %s %s" % (
    native_mesh["positions"] == hook_mesh["positions"],
    native_mesh["triangles"] == hook_mesh["triangles"],
    hook_mesh == class_mesh,
    len(native_mesh["positions"]) > 0,
    moved_native_mesh["positions"] == moved_hook_mesh["positions"],
    moved_native_mesh["triangles"] == moved_hook_mesh["triangles"],
)
"#,
        )
        .expect("the snippet has no NUL");
        if let Err(error) = py.run(&source, Some(&globals), None) {
            error.print(py);
            panic!("the mesh comparison failed");
        }
        let output: String = globals
            .get_item("OUTPUT")
            .expect("OUTPUT is set")
            .expect("OUTPUT is present")
            .extract()
            .expect("OUTPUT is a string");
        assert_eq!(
            output, "True True True True True True",
            "a shared shape meshes to the native bytes, placed or not"
        );
    });
}
