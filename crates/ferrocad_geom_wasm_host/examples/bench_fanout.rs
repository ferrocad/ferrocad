//! Fanout scaling on the fast geometry fixture.
//!
//! Sweeps `N` = face count and measures, per iteration:
//! - `elements` (names, the Slice 1 path);
//! - `sub-shapes` (owned handles, the Slice 2 fanout);
//! - the drain of the N queued drops at the start of the next host call;
//! - the full call + drop + drain lifecycle.
//!
//! Run with `--features component-model`.

#[cfg(not(feature = "component-model"))]
fn main() {
    eprintln!("run with --features component-model");
}

#[cfg(feature = "component-model")]
fn main() {
    use std::time::Instant;

    use ferrocad_geom::{ElementKind, GeometryBackend};
    use ferrocad_geom_wasm_host::WasmGeometryHost;

    const FIXTURE: &[u8] = include_bytes!("../fixtures/geometry/geometry.component.wasm");
    const ITERS: usize = 30;

    fn median(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(|a, b| a.partial_cmp(b).expect("finite timings"));
        samples[samples.len() / 2]
    }

    let host = WasmGeometryHost::from_bytes(FIXTURE).expect("load the geometry fixture");

    println!("fast fixture fanout (N = faces; median of {ITERS})");
    println!(
        "{:>6} {:>12} {:>14} {:>12} {:>14}",
        "N", "elements us", "sub-shapes us", "drain us", "lifecycle us"
    );

    for n in [12u32, 64, 256, 1024] {
        let parent = host.make_box(f64::from(n), 1.0, 1.0).expect("make_box");

        // Warm both paths and clear any queued drops.
        let _ = host.elements(&parent, ElementKind::Face);
        drop(host.sub_shapes(&parent, ElementKind::Face).expect("warm"));
        let _ = host.shape_hash(&parent);

        let mut elements = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            let start = Instant::now();
            let names = host.elements(&parent, ElementKind::Face);
            elements.push(start.elapsed().as_secs_f64() * 1e6);
            assert_eq!(names.len(), n as usize);
        }

        let mut fanout = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            // Drain the previous iteration outside the timed region.
            let _ = host.shape_hash(&parent);
            let start = Instant::now();
            let children = host
                .sub_shapes(&parent, ElementKind::Face)
                .expect("sub-shapes");
            fanout.push(start.elapsed().as_secs_f64() * 1e6);
            assert_eq!(children.len(), n as usize);
            drop(children);
        }

        let mut drains = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            let children = host
                .sub_shapes(&parent, ElementKind::Face)
                .expect("sub-shapes");
            drop(children);
            let start = Instant::now();
            let _ = host.shape_hash(&parent);
            drains.push(start.elapsed().as_secs_f64() * 1e6);
        }

        let mut lifecycle = Vec::with_capacity(ITERS);
        for _ in 0..ITERS {
            let _ = host.shape_hash(&parent);
            let start = Instant::now();
            let children = host
                .sub_shapes(&parent, ElementKind::Face)
                .expect("sub-shapes");
            drop(children);
            let _ = host.shape_hash(&parent);
            lifecycle.push(start.elapsed().as_secs_f64() * 1e6);
        }

        println!(
            "{:>6} {:>12.3} {:>14.3} {:>12.3} {:>14.3}",
            n,
            median(elements),
            median(fanout),
            median(drains),
            median(lifecycle),
        );
    }
}
