//! Integration test against the real OCCT wasm kernel.
//!
//! Run it with `OCCT_WASM_MODULE=target/wasm32-unknown-unknown/release/ferrocad_occt_wasm.wasm`.
//! Set `OCCT_WASM_MANIFEST` as well to load through the verified artifact path.
//! Without the variable the test is skipped, so an ordinary `cargo test` does
//! not need the wasm artifact.

use ferrocad_geom::{ElementKind, GeometryBackend, TessellationOptions};
use ferrocad_occt_wasm_host::OcctWasmBackend;
use ferrocad_types::{Placement, Rotation, Vector3};

fn backend() -> Option<OcctWasmBackend> {
    let wasm = std::env::var("OCCT_WASM_MODULE").ok()?;
    match std::env::var("OCCT_WASM_MANIFEST") {
        Ok(manifest) => Some(
            OcctWasmBackend::from_verified_path(manifest, wasm).expect("verified OCCT wasm kernel"),
        ),
        Err(_) => Some(OcctWasmBackend::from_path(wasm).expect("load the OCCT wasm kernel")),
    }
}

#[test]
fn conformance_slice() {
    let Some(backend) = backend() else {
        eprintln!("OCCT_WASM_MODULE is unset; skipping the kernel integration test");
        return;
    };
    let options = TessellationOptions::absolute(0.2);

    let boxed = backend.make_box(10.0, 10.0, 10.0).expect("make_box");
    let mesh = backend.tessellate(&boxed, &options).expect("tessellate");
    assert_eq!(mesh.triangles.len() / 3, 12);

    let edges = backend.elements(&boxed, ElementKind::Edge);
    assert_eq!(edges.len(), 12);
    let filleted = backend.fillet(&boxed, &edges[..1], 1.0).expect("fillet");
    let mesh = backend
        .tessellate(&filleted.shape, &options)
        .expect("tessellate fillet");
    assert_eq!(mesh.triangles.len() / 3, 40);

    let other = backend.make_box(10.0, 10.0, 10.0).expect("second box");
    let fused = backend.fuse(&boxed, &other, 0.0).expect("fuse");
    let brep = backend.save_shape(&fused.shape);
    assert!(!brep.is_empty());
    let loaded = backend.load_shape(&brep).expect("load BRep");
    assert_eq!(
        backend
            .tessellate(&loaded, &options)
            .expect("tessellate BRep")
            .triangles
            .len()
            / 3,
        12
    );

    let placement = Placement::new(Vector3::new(5.0, 0.0, 0.0), Rotation::identity());
    let placed = backend.place(&boxed, &placement).expect("place");
    assert_eq!(
        backend
            .tessellate(&placed, &options)
            .expect("tessellate placed")
            .triangles
            .len()
            / 3,
        12
    );
    let relocated = backend.relocate(&boxed, &placement).expect("relocate");
    assert_eq!(
        backend
            .tessellate(&relocated, &options)
            .expect("tessellate relocated")
            .triangles
            .len()
            / 3,
        12
    );

    let step = backend.step_bytes(&boxed).expect("write STEP");
    assert!(step.starts_with(b"ISO-10303-21"));
    let imported = backend.from_step_bytes(&step).expect("read STEP");
    assert_eq!(
        backend
            .tessellate(&imported, &options)
            .expect("tessellate STEP")
            .triangles
            .len()
            / 3,
        12
    );
}
