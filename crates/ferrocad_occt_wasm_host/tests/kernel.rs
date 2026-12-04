//! Integration test against the real OCCT wasm kernel.
//!
//! Run it with `OCCT_WASM_MODULE=target/kernel/ferrocad_occt_wasm.wasm`.
//! Set `OCCT_WASM_MANIFEST` as well to load through the verified artifact path.
//! Without the variable the test is skipped, so an ordinary `cargo test` does
//! not need the wasm artifact.
//!
//! The suite is shared with the native backend (`ferrocad_occt`): both run
//! `ferrocad_occt_conformance::run`, so the wasm doorway cannot quietly support
//! less than it claims.

use ferrocad_occt_conformance::run;
use ferrocad_occt_wasm_host::OcctWasmBackend;

fn backend() -> Option<OcctWasmBackend> {
    let wasm = std::env::var("OCCT_WASM_MODULE").ok()?;
    match std::env::var("OCCT_WASM_MANIFEST") {
        Ok(manifest) => Some(
            OcctWasmBackend::from_verified_path(manifest, wasm).expect("verified OCCT wasm kernel"),
        ),
        Err(_) => Some(OcctWasmBackend::from_path(wasm).expect("load the OCCT wasm kernel")),
    }
}

/// Ops the wasm doorway implements today.
///
/// This is a **floor**, not a ceiling: the suite may report more as supported,
/// and `assert_baseline` allows that. Remove a name only when an op is
/// deliberately dropped from the wire — never to make a regression pass.
const BASELINE: &[&str] = &[
    "make_box",
    "elements",
    "tessellate",
    "fuse",
    "cut",
    "fillet",
    "resolve",
    "place",
    "relocate",
    "save_shape",
    "load_shape",
    "step_roundtrip",
];

#[test]
fn conformance_slice() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the kernel conformance test");
        return;
    };
    let report = run(&backend);
    println!("{}", report.render());
    report.assert_baseline("wasm OCCT", BASELINE);
}
