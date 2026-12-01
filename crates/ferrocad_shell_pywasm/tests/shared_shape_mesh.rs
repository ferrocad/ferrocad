//! A shared `Part.Shape` reaches the native `MeshPart` entry point.
//!
//! `MeshPart.meshFromShape` documents a `Part.Shape`, and until the browser's native
//! `Shape` class goes, the shared class (`Part._shared`) must be accepted by the same
//! call: the mesh workbench is not going to take two shape types. The shared object
//! keeps a doorway handle, so the entry point resolves the id.

use ferrocad_core::Document;
use serde_json::Value;

#[test]
fn mesh_part_accepts_a_shared_shape() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            // A host that composes Part registers the kernel once at startup.
            ferrocad_part::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()));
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
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            let answer = host
                .call(
                    "evaluate",
                    &["import MeshPart\n\
                       import Part\n\
                       box = Part._shared.makeBox(10.0, 10.0, 10.0)\n\
                       mesh = MeshPart.meshFromShape(Shape=box)\n\
                       print(mesh.countPoints() > 0, mesh.countFacets() > 0)\n"],
                )
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{}", answer["output"]);
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                "True True",
                "a shared Shape meshes through the native MeshPart entry point"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}

/// The browser answers the same typed hook the desktop does.
///
/// `Shape.mesh(binary=True)` must not raise here: `Part._mesh_binary` resolves the shared
/// handle and packs the arrays. The triangle and point counts are checked against the
/// doorway's own `tessellate` at the same deflections, so the two paths are known to mesh
/// the same shape rather than merely to produce bytes.
#[test]
fn a_shared_shape_meshes_through_the_typed_hook() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            ferrocad_part::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()));
            {
                let mut registry = ferrocad_core::application()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                for name in registry.names() {
                    registry.close_document(&name);
                }
                registry.insert_document("SharedMeshHook", Document::new());
                registry.set_active("SharedMeshHook");
            }
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            let answer = host
                .call(
                    "evaluate",
                    &["import json\n\
                       import Part\n\
                       shared = Part._shared.makeBox(10.0, 10.0, 10.0)\n\
                       mesh = shared.mesh(0.5, 0.5, True)\n\
                       counts = json.loads(Part.call(json.dumps({\n\
                           'call': 'tessellate', 'shape': shared._handle, 'tolerance': 0.5,\n\
                       })))[\"result\"]\n\
                       print(\n\
                           len(mesh[\"positions\"]) // 12 == counts[\"points\"],\n\
                           len(mesh[\"triangles\"]) // 12 == counts[\"triangles\"],\n\
                           len(mesh[\"positions\"]) > 0,\n\
                       )\n"],
                )
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{}", answer["output"]);
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                "True True True",
                "the browser packs the same mesh the doorway describes"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
