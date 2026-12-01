//! The CPython half of the cross-engine shared `Mesh` contract.
//!
//! `contracts/python-api/mesh_class.py` is run here and, with the same expected output,
//! under RustPython in `ferrocad_shell_pywasm/tests/mesh_class_contract.rs`. Both engines
//! install `python/_mesh_shared.py` as `Mesh._shared` and answer through
//! `ferrocad_mesh::doorway`, so this is what keeps the one shared Python mesh class
//! honest on the desktop too.

use std::ffi::CString;

use pyo3::prelude::*;
use pyo3::types::PyDict;

const SCRIPT: &str = include_str!("../../../contracts/python-api/mesh_class.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/mesh_class.expected");

/// Register the four built-in modules before the interpreter initialises.
fn boot() {
    static BOOT: std::sync::Once = std::sync::Once::new();
    BOOT.call_once(|| {
        use ferrocad_mesh_py::{Mesh as mesh_module, MeshPart as meshpart_module};
        use ferrocad_part_py::Part as part_module;
        use ferrocad_py::ferrocad as ferrocad_module;
        pyo3::append_to_inittab!(ferrocad_module);
        pyo3::append_to_inittab!(part_module);
        pyo3::append_to_inittab!(mesh_module);
        pyo3::append_to_inittab!(meshpart_module);
        pyo3::prepare_freethreaded_python();
    });
}

#[test]
fn the_shared_mesh_class_matches_the_browser() {
    boot();
    Python::with_gil(|py| {
        let globals = PyDict::new(py);
        globals
            .set_item("PYTHON_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/../../python"))
            .expect("set PYTHON_DIR");
        globals
            .set_item("CONTRACT_SCRIPT", SCRIPT)
            .expect("set the script");

        // `PYTHON_DIR` is the repo's `python/`, so both shared modules are the sources
        // the browser embeds. Installing them is what the desktop boot does; `install`
        // fills only names the native modules do not define.
        let source = CString::new(
            r#"
import sys
sys.path.insert(0, PYTHON_DIR)
import Part
import _part_shared
Part._shared = _part_shared
sys.modules["Part._shared"] = _part_shared
import Mesh
import MeshPart
import _mesh_shared
_mesh_shared.install(Mesh)
# `install` fills only names the module does not define, so the desktop keeps its
# native classes and gains the shared one beside them.
assert Mesh.Mesh is not _mesh_shared.Mesh, "install must keep the native Mesh"
assert MeshPart.meshFromShape is not _mesh_shared.MeshPart.meshFromShape, "install must keep the native MeshPart"
import io, contextlib
_buf = io.StringIO()
with contextlib.redirect_stdout(_buf):
    exec(CONTRACT_SCRIPT, globals())
OUTPUT = _buf.getvalue().strip()
"#,
        )
        .expect("the snippet has no NUL");
        if let Err(error) = py.run(&source, Some(&globals), None) {
            error.print(py);
            panic!("the shared Mesh contract failed");
        }
        let output: String = globals
            .get_item("OUTPUT")
            .expect("OUTPUT is set")
            .expect("OUTPUT is present")
            .extract()
            .expect("OUTPUT is a string");
        assert_eq!(
            output,
            EXPECTED.trim(),
            "the CPython shared Mesh class\n--- actual ---\n{output}\n--- expected ---\n{}",
            EXPECTED.trim()
        );
    });
}
