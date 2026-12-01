//! The RustPython half of the mod-events contract.
//!
//! `contracts/python-api/mod_events.py` is run here and, with the same expected output,
//! under CPython in `ferrocad_py/tests/mod_events_contract.rs`. The host's emission of
//! the four ids is the shell's (`ferrocad_shell_doc`'s tests); this is the half a mod
//! touches — the subscription registry and its rules.

use serde_json::Value;

const SCRIPT: &str = include_str!("../../../contracts/python-api/mod_events.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/mod_events.expected");

#[test]
fn the_event_registry_matches_the_desktop() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            let answer = host.call("evaluate", &[SCRIPT]).expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{answer}");
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                EXPECTED.trim(),
                "the RustPython event registry"
            );
        })
        .expect("a worker thread")
        .join()
        .expect("no panic");
}
