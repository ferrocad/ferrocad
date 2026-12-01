//! The RustPython half of the cross-engine shared `Mesh` contract.
//!
//! `contracts/python-api/mesh_class.py` is run here and, with the same expected output,
//! under CPython in `ferrocad_mesh_py/tests/mesh_class_contract.rs`. Both engines install
//! `python/_mesh_shared.py` as `Mesh._shared` and answer through `ferrocad_mesh::doorway`,
//! so this is what keeps the one shared Python mesh class honest.

use ferrocad_core::Document;
use serde_json::Value;

const SCRIPT: &str = include_str!("../../../contracts/python-api/mesh_class.py");
const EXPECTED: &str = include_str!("../../../contracts/python-api/mesh_class.expected");

#[test]
fn the_shared_mesh_class_matches_the_desktop() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            // A host that composes Part and Mesh registers both once at startup; a
            // document would do it, but this host needs none before evaluating.
            ferrocad_part::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()));
            ferrocad_mesh::register();
            {
                let mut registry = ferrocad_core::application()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                for name in registry.names() {
                    registry.close_document(&name);
                }
                registry.insert_document("SharedMesh", Document::new());
                registry.set_active("SharedMesh");
            }
            // `live()` boots the shared facade and installs both `_part_shared` and
            // `_mesh_shared` as their modules' `_shared`. The browser has no native Mesh,
            // so the shared class must be the module's whole surface; the guard runs
            // before the shared contract.
            let source = format!(
                "import Mesh\n\
                 assert Mesh.Mesh is Mesh._shared.Mesh, 'the browser must install the shared Mesh'\n\
                 {SCRIPT}"
            );
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            let answer = host
                .call("evaluate", &[source.as_str()])
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{}", answer["output"]);
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                EXPECTED.trim(),
                "the RustPython shared Mesh class"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
