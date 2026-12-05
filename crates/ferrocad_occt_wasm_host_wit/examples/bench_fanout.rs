//! Fanout on the real OCCT component: `elements` (names) vs `sub-shapes`
//! (owned handles) on a box and a higher-topology filleted/fused solid.
//!
//! Run with `--features component-model` after `build-geometry.sh`:
//!
//! ```sh
//! cargo run --release -p ferrocad_occt_wasm_host_wit \
//!     --features component-model --example bench_fanout
//! ```
//!
//! The delta `sub-shapes - elements` is the WIT resource-fanout cost on top of
//! the same OCCT sub-shape extraction. `drain` is the deferred-drop burst on the
//! next host call; `lifecycle` times call + drop + drain together.

#[cfg(not(feature = "component-model"))]
fn main() {
    eprintln!("run with --features component-model");
}

#[cfg(feature = "component-model")]
fn main() {
    use std::path::PathBuf;
    use std::time::Instant;

    use ferrocad_geom::{ElementKind, GeometryBackend};
    use ferrocad_geom_wasm_host::WasmGeometryHost;

    const ITERS: usize = 20;

    fn median(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(|a, b| a.partial_cmp(b).expect("finite timings"));
        samples[samples.len() / 2]
    }

    fn measure(
        host: &WasmGeometryHost,
        shape: &ferrocad_geom::Shape,
        kind: ElementKind,
    ) -> Option<Row> {
        let names = host.elements(shape, kind);
        let n = names.len();
        if n <= 1 {
            return None;
        }

        // Warm both paths and clear queued drops.
        let _ = host.elements(shape, kind);
        drop(host.sub_shapes(shape, kind).expect("warm fanout"));
        let _ = host.shape_hash(shape);

        let mut elements = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            let start = Instant::now();
            let found = host.elements(shape, kind);
            elements.push(start.elapsed().as_secs_f64() * 1e6);
            assert_eq!(found.len(), n);
        }

        let mut fanout = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            let _ = host.shape_hash(shape);
            let start = Instant::now();
            let children = host.sub_shapes(shape, kind).expect("sub-shapes");
            fanout.push(start.elapsed().as_secs_f64() * 1e6);
            assert_eq!(children.len(), n);
            drop(children);
        }

        let mut drains = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            let children = host.sub_shapes(shape, kind).expect("sub-shapes");
            drop(children);
            let start = Instant::now();
            let _ = host.shape_hash(shape);
            drains.push(start.elapsed().as_secs_f64() * 1e6);
        }

        let mut lifecycle = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            let _ = host.shape_hash(shape);
            let start = Instant::now();
            let children = host.sub_shapes(shape, kind).expect("sub-shapes");
            drop(children);
            let _ = host.shape_hash(shape);
            lifecycle.push(start.elapsed().as_secs_f64() * 1e6);
        }

        Some(Row {
            n,
            elements: median(elements),
            fanout: median(fanout),
            drain: median(drains),
            lifecycle: median(lifecycle),
        })
    }

    struct Row {
        n: usize,
        elements: f64,
        fanout: f64,
        drain: f64,
        lifecycle: f64,
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target")
        .join("ferrocad_geometry.component.wasm");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!(
            "missing {}; build it with sh crates/ferrocad_occt_wasm_host_wit/build-geometry.sh",
            path.display()
        );
        return;
    };

    let host = WasmGeometryHost::from_bytes(&bytes).expect("load the geometry component");
    let box_shape = host.make_box(10.0, 10.0, 10.0).expect("make_box");
    let edge = host
        .elements(&box_shape, ElementKind::Edge)
        .into_iter()
        .next()
        .expect("an edge");
    let filleted = host.fillet(&box_shape, &[edge], 1.0).expect("fillet").shape;
    let small = host.make_box(5.0, 5.0, 5.0).expect("small box");
    let fused = host.fuse(&filleted, &small, 1e-6).expect("fuse").shape;

    println!("OCCT component fanout (median of {ITERS})");
    println!(
        "{:<10} {:<5} {:>6} {:>12} {:>14} {:>12} {:>12} {:>14}",
        "solid",
        "kind",
        "N",
        "elements us",
        "sub-shapes us",
        "delta us",
        "drain us",
        "lifecycle us"
    );
    for (name, shape) in [
        ("box", &box_shape),
        ("fillet", &filleted),
        ("fused", &fused),
    ] {
        for (kind_name, kind) in [("Face", ElementKind::Face), ("Edge", ElementKind::Edge)] {
            if let Some(row) = measure(&host, shape, kind) {
                println!(
                    "{:<10} {:<5} {:>6} {:>12.3} {:>14.3} {:>12.3} {:>12.3} {:>14.3}",
                    name,
                    kind_name,
                    row.n,
                    row.elements,
                    row.fanout,
                    row.fanout - row.elements,
                    row.drain,
                    row.lifecycle,
                );
            }
        }
    }
}
