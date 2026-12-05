//! Worker handoff cost: the mpsc + reply hop vs. cheap guest calls.
//!
//! `ping` round-trips the worker channel without touching the guest, so it is
//! the per-call cost the worker adds over the old in-process host. The
//! `shape-hash` and `make-box` rows include that hop plus the WIT call.
//!
//! Run with `--features component-model`.

#[cfg(not(feature = "component-model"))]
fn main() {
    eprintln!("run with --features component-model");
}

#[cfg(feature = "component-model")]
fn main() {
    use std::time::Instant;

    use ferrocad_geom::GeometryBackend;
    use ferrocad_geom_wasm_host::WasmGeometryHost;

    const FIXTURE: &[u8] = include_bytes!("../fixtures/geometry/geometry.component.wasm");

    fn median(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(|a, b| a.partial_cmp(b).expect("finite timings"));
        samples[samples.len() / 2]
    }

    fn time(iters: usize, mut run: impl FnMut()) -> f64 {
        let mut samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            let start = Instant::now();
            run();
            samples.push(start.elapsed().as_secs_f64() * 1e6);
        }
        median(samples)
    }

    let host = WasmGeometryHost::from_bytes(FIXTURE).expect("load the geometry fixture");
    let shape = host.make_box(4.0, 1.0, 1.0).expect("make_box");

    // Warm both the guest and the worker.
    for _ in 0..100 {
        host.ping().expect("ping");
        let _ = host.shape_hash(&shape).expect("hash");
    }

    let ping = time(2_000, || {
        host.ping().expect("ping");
    });
    let hash = time(2_000, || {
        let _ = host.shape_hash(&shape).expect("hash");
    });
    let make = time(500, || {
        let _ = host.make_box(4.0, 1.0, 1.0).expect("make_box");
    });

    println!("worker handoff (median us, release)");
    println!("ping (channel only)      {ping:>8.3}");
    println!(
        "shape-hash (+ WIT call)  {hash:>8.3}   guest work ~{:.3}",
        hash - ping
    );
    println!(
        "make-box (+ WIT call)    {make:>8.3}   guest work ~{:.3}",
        make - ping
    );
    println!();
    println!("The worker adds the `ping` row per call; it is the delta vs the");
    println!("pre-worker in-process host. `make-box` also allocates a resource.");
}
