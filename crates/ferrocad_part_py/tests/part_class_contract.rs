//! The CPython half of the cross-engine shared `Part` contract.
//!
//! `contracts/python-api/part_class.py` is run here and, with the same expected output,
//! under RustPython in `ferrocad_shell_pywasm/tests/part_class_contract.rs`. Both
//! engines install `python/_part_shared.py` as `Part._shared` and answer through
//! `ferrocad_part::geometry`, so this is what keeps the one shared Python `Part` class
//! honest.

use std::ffi::CString;

use pyo3::prelude::*;
use pyo3::types::PyDict;

const SCRIPT: &str = include_str!("../../../contracts/python-api/part_class.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/part_class.expected");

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
fn the_shared_part_class_matches_the_browser() {
    boot();
    Python::with_gil(|py| {
        let globals = PyDict::new(py);
        globals
            .set_item("PYTHON_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/../../python"))
            .expect("set PYTHON_DIR");
        globals
            .set_item("CONTRACT_SCRIPT", SCRIPT)
            .expect("set the script");

        // `PYTHON_DIR` is the repo's `python/`, so the module the contract reads as
        // `Part._shared` is the same `_part_shared.py` the browser embeds.
        let source = CString::new(
            r#"
import sys
sys.path.insert(0, PYTHON_DIR)
import _part_shared
import Part
Part._shared = _part_shared
sys.modules["Part._shared"] = _part_shared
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
            panic!("the shared Part contract failed");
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
            "the CPython shared Part class\n--- actual ---\n{output}\n--- expected ---\n{}",
            EXPECTED.trim()
        );
    });
}
