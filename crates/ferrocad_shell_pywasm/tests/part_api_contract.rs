//! The RustPython half of the cross-engine geometry contract.
//!
//! `contracts/python-api/part_api.py` is run here and, with the same expected output,
//! under CPython in `ferrocad_part_py/tests/part_api_contract.rs`. Both engines answer
//! through `ferrocad_part::geometry`.

use ferrocad_core::Document;
use ferrocad_shell_api::ScriptHost as _;
use serde_json::Value;

const SCRIPT: &str = include_str!("../../../contracts/python-api/part_api.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/part_api.expected");

#[test]
fn the_geometry_api_matches_the_desktop() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            // No document is opened here, so nothing else would register the kernel;
            // a host that composes Part does it once at startup, and so do we. The host
            // owns the registry, so it is also what opens the document the script uses.
            ferrocad_part::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()));
            {
                let mut registry = ferrocad_core::application()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                for name in registry.names() {
                    registry.close_document(&name);
                }
                registry.insert_document("Geometry", Document::new());
                registry.set_active("Geometry");
            }
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            let answer = host.call("evaluate", &[SCRIPT]).expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{}", answer["output"]);
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                EXPECTED.trim(),
                "the RustPython geometry API"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
