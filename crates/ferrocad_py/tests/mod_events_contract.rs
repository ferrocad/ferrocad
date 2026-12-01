//! The CPython half of the mod-events contract.
//!
//! `contracts/python-api/mod_events.py` is run here and, with the same expected output,
//! under RustPython in `ferrocad_shell_pywasm/tests/mod_events_contract.rs`.

use std::ffi::CString;

use pyo3::prelude::*;
use pyo3::types::PyDict;

const SCRIPT: &str = include_str!("../../../contracts/python-api/mod_events.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/mod_events.expected");

fn boot() {
    static BOOT: std::sync::Once = std::sync::Once::new();
    BOOT.call_once(|| {
        use ferrocad_py::ferrocad as ferrocad_module;
        pyo3::append_to_inittab!(ferrocad_module);
        pyo3::prepare_freethreaded_python();
    });
}

#[test]
fn the_event_registry_matches_the_browser() {
    boot();
    Python::with_gil(|py| {
        let globals = PyDict::new(py);
        globals
            .set_item("PYTHON_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/../../python"))
            .expect("set PYTHON_DIR");
        globals.set_item("CONTRACT_SCRIPT", SCRIPT).expect("set the script");

        let source = CString::new(
            r#"
import sys
sys.path.insert(0, PYTHON_DIR)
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
            panic!("the contract script failed");
        }
        let output: String = globals
            .get_item("OUTPUT")
            .expect("OUTPUT is set")
            .expect("OUTPUT is present")
            .extract()
            .expect("OUTPUT is a string");
        assert_eq!(output, EXPECTED.trim(), "the CPython event registry");
    });
}
