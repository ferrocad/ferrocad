//! The CPython half of the cross-engine geometry contract.
//!
//! `contracts/python-api/part_api.py` is run here and, with the same expected output,
//! under RustPython in `ferrocad_shell_pywasm/tests/part_api_contract.rs`. Both
//! engines answer through `ferrocad_part::geometry`, so this is what keeps the
//! shared Python `Part` class honest.

use std::ffi::CString;

use pyo3::prelude::*;
use pyo3::types::PyDict;

const SCRIPT: &str = include_str!("../../../contracts/python-api/part_api.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/part_api.expected");

/// Register both built-in modules before the interpreter initialises.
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
fn the_geometry_api_matches_the_browser() {
    boot();
    Python::with_gil(|py| {
        let globals = PyDict::new(py);
        globals
            .set_item("PYTHON_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/../../python"))
            .expect("set PYTHON_DIR");
        globals
            .set_item("CONTRACT_SCRIPT", SCRIPT)
            .expect("set the script");

        // The assignment half goes through the shared `FreeCAD` facade, which is Python
        // source on disk; the extension is the built-in `ferrocad` it imports.
        let source = CString::new(
            r#"
import sys
sys.path.insert(0, PYTHON_DIR)
# A desktop host installs the shared `Part` class at boot
# (`ferrocad_shell_python::bootstrap`); this harness models that, so `body.Shape`
# answers a `Shape` here exactly as it does in the app.
import Part, _part_shared
Part._shared = _part_shared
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
            panic!("the geometry contract failed");
        }
        let output: String = globals
            .get_item("OUTPUT")
            .expect("OUTPUT is set")
            .expect("OUTPUT is present")
            .extract()
            .expect("OUTPUT is a string");
        assert_eq!(output, EXPECTED.trim(), "the CPython geometry API");
    });
}
