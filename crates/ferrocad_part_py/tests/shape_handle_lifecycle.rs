//! A typed read mints its own handle, and a wrapper releases only its own.
//!
//! `obj.Shape` now answers a **fresh** handle each time (`ops::property_to_handle_value`),
//! so `Shape.__del__` can release the id it holds without invalidating the next read or
//! another wrapper over the same value. The document keeps the value it stored.
//!
//! The other half of the rule is that nothing else mints: the `properties` row payload
//! is display text, and a panel refresh must not grow the registry.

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
fn a_read_mints_a_handle_and_releasing_one_leaves_the_rest() {
    boot();
    Python::with_gil(|py| {
        let globals = PyDict::new(py);
        globals
            .set_item(
                "PYTHON_DIR",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../python"),
            )
            .expect("set PYTHON_DIR");
        let source = CString::new(
            r#"
import sys
sys.path.insert(0, PYTHON_DIR)
import _part_shared
import Part
Part._shared = _part_shared

import ferrocad
import FreeCAD
from FreeCAD._shared import Document

document = FreeCAD.newDocument("HandleLifecycle")
objects = Document(document.Name)
body = objects.addObject("Part::Feature", "Body")

box = Part._shared.makeBox(10.0, 10.0, 10.0)
body.Shape = box

first = body.Shape
second = body.Shape
IDS = (first._handle["id"], second._handle["id"])

# The panel payload is text; it must not mint a handle.
before = None
del first
reread = body.Shape

OUTPUT = "%s %s %s %s" % (
    IDS[0] != IDS[1],
    second.isValid(),
    reread.isValid(),
    round(second.Volume, 3) == 1000.0,
)
"#,
        )
        .expect("the snippet has no NUL");
        if let Err(error) = py.run(&source, Some(&globals), None) {
            error.print(py);
            panic!("the handle lifecycle script failed");
        }

        let output: String = globals
            .get_item("OUTPUT")
            .expect("OUTPUT is set")
            .expect("OUTPUT is present")
            .extract()
            .expect("OUTPUT is a string");
        assert_eq!(output, "True True True True");

        let ids: (u64, u64) = globals
            .get_item("IDS")
            .expect("IDS is set")
            .expect("IDS is present")
            .extract()
            .expect("IDS is a pair");
        assert!(
            ferrocad_doc_api::handles::get(ids.0).is_none(),
            "`del` released the first wrapper's handle"
        );
        assert!(
            ferrocad_doc_api::handles::get(ids.1).is_some(),
            "the second wrapper's handle is its own"
        );

        // Two reads that are then dropped: the panel payload must not add handles.
        let before = ferrocad_doc_api::handles::len();
        let payload = CString::new(
            r#"
import ferrocad
ferrocad.dispatch(
    {"call": "properties", "document": "HandleLifecycle", "object": "Body"}
)
ferrocad.dispatch({"call": "object", "document": "HandleLifecycle", "object": "Body"})
"#,
        )
        .expect("the snippet has no NUL");
        py.run(&payload, Some(&globals), None)
            .expect("the payload calls run");
        assert_eq!(
            ferrocad_doc_api::handles::len(),
            before,
            "the properties/object payloads are text and must not mint handles"
        );
    });
}
