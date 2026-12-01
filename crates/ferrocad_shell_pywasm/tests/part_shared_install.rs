//! The runtime installs the shared `Part` class, not only the native one.
//!
//! `python/_part_shared.py` is the single `Part` implementation over the geometry
//! doorway; `contracts/python-api/part_class.py` proves it answers the same on both
//! engines. This is the other half: that a booted runtime actually hands it out as
//! `Part._shared`, so a script reaches it without installing anything itself.

use serde_json::Value;

#[test]
fn the_runtime_installs_the_shared_part_class() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            let answer = host
                .call(
                    "evaluate",
                    &["import Part\nprint(Part._shared.Shape.__name__, Part._shared.makeBox.__name__)\n"],
                )
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{}", answer["output"]);
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                "Shape makeBox",
                "Part._shared is the shared class set"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
