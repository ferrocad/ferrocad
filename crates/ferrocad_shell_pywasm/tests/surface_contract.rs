//! The RustPython half of the cross-engine surface contract.
//!
//! `contracts/surface/object_surface.py` is run here and, with the same expected output,
//! under CPython in `ferrocad_py/tests/surface_contract.rs`. This is the gate the shared
//! surface rests on: a change that only one engine gets is a red test, not a browser
//! report.

use ferrocad_core::Document;
use ferrocad_shell_api::app::ScriptHost;
use serde_json::Value;

const SCRIPT: &str = include_str!("../../../contracts/surface/object_surface.py");
const EXPECTED: &str = include_str!("../../../contracts/surface/object_surface.expected");

#[test]
fn the_object_surface_matches_the_desktop() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            ferrocad_core::application()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert_document("Contract", Document::new());
            let answer = host.call("evaluate", &[SCRIPT]).expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{answer}");
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                EXPECTED.trim(),
                "the RustPython surface"
            );
        })
        .expect("a worker thread")
        .join()
        .expect("no panic");
}
