//! The RustPython half of the cross-engine shared `Part` contract.
//!
//! `contracts/python-api/part_class.py` is run here and, with the same expected output,
//! under CPython in `ferrocad_part_py/tests/part_class_contract.rs`. Both engines install
//! `python/_part_shared.py` as `Part._shared` and answer through `ferrocad_part::geometry`.

use ferrocad_core::Document;
use serde_json::Value;

const SCRIPT: &str = include_str!("../../../contracts/python-api/part_class.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/part_class.expected");
const SHARED: &str = include_str!("../../../python/_part_shared.py");

#[test]
fn the_shared_part_class_matches_the_desktop() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            // No document is opened here, so nothing else would register the kernel;
            // a host that composes Part does it once at startup, and so do we.
            ferrocad_part::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()));
            {
                let mut registry = ferrocad_core::application()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                for name in registry.names() {
                    registry.close_document(&name);
                }
                registry.insert_document("SharedPart", Document::new());
                registry.set_active("SharedPart");
            }
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");

            // The browser has no filesystem import path, so the module is embedded and
            // installed as `Part._shared`, exactly as the desktop preamble does. The raw
            // string keeps the module's `"""` docstrings from closing the literal.
            let preamble = format!(
                "SOURCE = r'''{}'''\n\
                 import sys, types, Part\n\
                 _m = types.ModuleType('Part._shared')\n\
                 exec(SOURCE, _m.__dict__)\n\
                 sys.modules['Part._shared'] = _m\n\
                 Part._shared = _m\n",
                SHARED
            );
            let source = format!("{preamble}{SCRIPT}");
            let answer = host
                .call("evaluate", &[source.as_str()])
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{}", answer["output"]);
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                EXPECTED.trim(),
                "the RustPython shared Part class"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
