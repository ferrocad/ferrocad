//! The desktop boot installs the shared `Part` class as `Part._shared`.
//!
//! `python/_part_shared.py` is the one `Part` implementation over the geometry
//! doorway; `contracts/python-api/part_class.py` proves both engines answer with it the
//! same. The browser runtime installs it at boot (`part_shared_install.rs`); this is the
//! desktop half — a booted composition hands it out too, from the same file on disk.

use std::sync::Once;

use ferrocad_shell_api::app::{AppBackend, ScriptHost};
use ferrocad_shell_python::{PythonScriptHost, python};
use ferrocad_shell_rust::{DocumentBackend, PartEngine};

#[test]
fn the_desktop_boot_installs_the_shared_part_class() {
    static BOOT: Once = Once::new();
    BOOT.call_once(|| {
        ferrocad_combined_py::register_builtins();
        // Headless (`GuiUp == 0`): the parameter store stays in memory.
        python::configure("ferrocad_shell", &[], &[], false);
    });
    let mut backend =
        PartEngine::shared_backend().with_script_host(Box::new(PythonScriptHost));
    backend.bootstrap().expect("the composition boots");

    let answer = python::evaluate(
        "import Part\nprint(Part._shared.Shape.__name__, Part._shared.makeBox.__name__)",
    )
    .expect("evaluate runs");
    assert!(answer.ok, "{}", answer.output);
    assert_eq!(
        answer.output.trim(),
        "Shape makeBox",
        "Part._shared is the shared class set, not the native one"
    );
}
