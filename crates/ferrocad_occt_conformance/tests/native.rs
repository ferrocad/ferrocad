//! The shared suite against the native reference backend.
//!
//! Kept in the conformance crate rather than `ferrocad_occt` so the suite can
//! dev-depend on the published backend without putting a version-less path
//! dependency in a publishable manifest. The `wasm` job runs the same suite
//! through `ferrocad_occt_wasm_host/tests/kernel.rs`.

use ferrocad_occt::OcctBackend;
use ferrocad_occt_conformance::run;

#[test]
fn native_backend_satisfies_the_full_conformance_suite() {
    let backend = OcctBackend::new();
    let report = run(&backend);
    report.assert_full("native OCCT");
}
