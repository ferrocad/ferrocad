//! Per-op bench across the **product** geometry doorways, side by side:
//! native OCCT, the shipped raw-ABI wasm kernel, and the WIT product component.
//!
//! ```sh
//! # raw + WIT
//! cargo run --release -p ferrocad_occt_wasm_host_wit --example bench_ops \
//!     --features component-model
//!
//! # add the native OCCT column
//! cargo run --release -p ferrocad_occt_wasm_host_wit --example bench_ops \
//!     --features component-model,native-bench
//! ```
//!
//! Each lane is a real `GeometryBackend` the app can install:
//!
//! - **native** — [`ferrocad_occt::OcctBackend`], in-process native OCCT;
//! - **raw** — [`ferrocad_occt_wasm_host::OcctWasmBackend`] over the shipped
//!   `target/kernel/ferrocad_occt_wasm.wasm` (the raw `alloc`/`dealloc`/`invoke`
//!   ABI on a worker thread);
//! - **WIT** — [`ferrocad_geom_wasm_host::WasmGeometryHost`] over
//!   `target/ferrocad_geometry.component.wasm` (the `ferrocad:geometry` world).
//!
//! Every lane runs the same fixed script through [`GeometryBackend`]: build a
//! 10 mm box; fillet one edge; fuse the filleted box with a 5 mm box;
//! tessellate a plain box (12 triangles); save a plain box (~3.7 KB BRep). Ops
//! that need a shape build it untimed before the measurement. Because the two
//! wasm lanes are worker-thread hosts, their numbers include the channel round
//! trip the product pays — that is the point of measuring the product doorways
//! rather than an in-process side channel.
//!
//! The two wasm lanes run the same OCCT source, so their geometry is compared
//! for equality as a control. The native lane is a different OCCT build, so its
//! bytes are reported, not compared.
//!
//! The WIT world wires a subset of the trait today, so its conformance line
//! shows many `unsupported` checks: that is the remaining WIT feature-parity
//! backlog, and the bench reports it rather than hiding it.

#[cfg(feature = "component-model")]
fn main() {
    if let Err(error) = real_main() {
        eprintln!("bench failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(feature = "component-model"))]
fn main() {
    eprintln!("build with --features component-model[,native-bench]");
    std::process::exit(2);
}

#[cfg(feature = "component-model")]
use std::collections::BTreeMap;
#[cfg(feature = "component-model")]
use std::time::Instant;

#[cfg(feature = "component-model")]
use ferrocad_geom::{ElementKind, GeometryBackend, TessellationOptions};
#[cfg(feature = "component-model")]
use ferrocad_geom_wasm_host::WasmGeometryHost;
#[cfg(feature = "component-model")]
use ferrocad_occt_wasm_host::OcctWasmBackend;

#[cfg(feature = "native-bench")]
use ferrocad_occt::OcctBackend;

#[cfg(feature = "component-model")]
const FRAME_US: f64 = 16_670.0; // 16.67 ms

/// The five ops every lane is timed on, in table order.
#[cfg(feature = "component-model")]
const OPS: [&str; 5] = ["make_box", "fillet", "fuse", "tessellate", "save_shape"];

#[cfg(feature = "component-model")]
struct Samples {
    times: BTreeMap<&'static str, Vec<f64>>,
    triangles: usize,
    brep_len: usize,
    brep: Vec<u8>,
}

#[cfg(feature = "component-model")]
fn micros(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e6
}

#[cfg(feature = "component-model")]
fn record(times: &mut BTreeMap<&'static str, Vec<f64>>, op: &'static str, value: f64) {
    times.entry(op).or_default().push(value);
}

#[cfg(feature = "component-model")]
fn median(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[sorted.len() / 2]
}

/// Run the fixed op script once per iteration against any `GeometryBackend`.
#[cfg(feature = "component-model")]
fn run_backend(backend: &dyn GeometryBackend, iterations: usize) -> Result<Samples, String> {
    let mut times = BTreeMap::new();
    let options = TessellationOptions {
        linear_deflection: Some(0.2),
        angular_deflection: 0.5,
        relative: false,
    };
    let mut triangles = 0;
    let mut brep = Vec::new();

    for _ in 0..iterations {
        let start = Instant::now();
        let a = backend
            .make_box(10.0, 10.0, 10.0)
            .map_err(|e| e.to_string())?;
        record(&mut times, "make_box", micros(start));

        let edge = backend
            .elements(&a, ElementKind::Edge)
            .into_iter()
            .next()
            .ok_or("a box has an edge")?;
        let start = Instant::now();
        let b = backend
            .fillet(&a, std::slice::from_ref(&edge), 1.0)
            .map_err(|e| e.to_string())?;
        record(&mut times, "fillet", micros(start));

        let c = backend.make_box(5.0, 5.0, 5.0).map_err(|e| e.to_string())?; // setup, untimed
        let start = Instant::now();
        let d = backend
            .fuse(&b.shape, &c, 1e-6)
            .map_err(|e| e.to_string())?;
        record(&mut times, "fuse", micros(start));

        let e = backend
            .make_box(10.0, 10.0, 10.0)
            .map_err(|e| e.to_string())?; // setup, untimed
        let start = Instant::now();
        let mesh = backend
            .tessellate(&e, &options)
            .map_err(|e| e.to_string())?;
        record(&mut times, "tessellate", micros(start));

        let f = backend
            .make_box(10.0, 10.0, 10.0)
            .map_err(|e| e.to_string())?; // setup, untimed
        let start = Instant::now();
        let saved = backend.save_shape(&f);
        record(&mut times, "save_shape", micros(start));

        let _ = &d;
        triangles = mesh.triangles.len() / 3;
        brep = saved;
    }

    Ok(Samples {
        times,
        triangles,
        brep_len: brep.len(),
        brep,
    })
}

/// The two wasm lanes run the same OCCT source: geometry must be identical.
#[cfg(feature = "component-model")]
fn compare_geometry(raw: &Samples, wit: &Samples) -> Result<(), String> {
    if raw.triangles != wit.triangles {
        return Err(format!(
            "triangle count differs: raw {} vs WIT {}",
            raw.triangles, wit.triangles
        ));
    }
    if raw.brep.len() != wit.brep.len() {
        return Err(format!(
            "BRep length differs: raw {} vs WIT {}",
            raw.brep.len(),
            wit.brep.len()
        ));
    }
    if raw.brep != wit.brep {
        let at = raw
            .brep
            .iter()
            .zip(&wit.brep)
            .position(|(l, r)| l != r)
            .unwrap_or(0);
        return Err(format!("BRep bytes differ at offset {at}"));
    }
    Ok(())
}

/// One conformance line per lane; the unsupported count is the WIT backlog.
#[cfg(feature = "component-model")]
fn conformance_line(label: &str, backend: &dyn GeometryBackend) -> String {
    let report = ferrocad_occt_conformance::run(backend);
    let mut line = format!(
        "{label:<7} conformance: {} supported, {} unsupported, {} failed",
        report.supported.len(),
        report.unsupported.len(),
        report.failed.len()
    );
    for failure in &report.failed {
        line.push_str(&format!("\n  FAILED {}: {}", failure.check, failure.detail));
    }
    line
}

#[cfg(feature = "component-model")]
fn real_main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let raw_path = std::env::var("OCCT_WASM_MODULE")
        .unwrap_or_else(|_| "target/kernel/ferrocad_occt_wasm.wasm".to_string());
    let wit_path = std::env::var("OCCT_WASM_COMPONENT")
        .unwrap_or_else(|_| "target/ferrocad_geometry.component.wasm".to_string());
    let iterations: usize = std::env::var("BENCH_ITERS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);

    eprintln!("loading raw kernel:      {raw_path}");
    let raw = OcctWasmBackend::from_path(&raw_path)?;

    eprintln!("loading WIT component:   {wit_path}");
    let wit_bytes = std::fs::read(&wit_path)?;
    let wit = WasmGeometryHost::from_bytes(&wit_bytes)?;

    eprintln!("warming up ...");
    run_backend(&raw, 1)?;
    run_backend(&wit, 1)?;
    #[cfg(feature = "native-bench")]
    run_backend(&OcctBackend::new(), 1)?;

    eprintln!("measuring {iterations} iteration(s) per lane ...");
    let raw_samples = run_backend(&raw, iterations)?;
    let wit_samples = run_backend(&wit, iterations)?;
    compare_geometry(&raw_samples, &wit_samples)?;

    #[cfg(feature = "native-bench")]
    let native_samples = Some(run_backend(&OcctBackend::new(), iterations)?);
    #[cfg(not(feature = "native-bench"))]
    let native_samples: Option<Samples> = None;

    println!();
    match &native_samples {
        Some(native) => println!(
            "geometry: native {} tri / {} B, raw {} tri / {} B, WIT {} tri / {} B",
            native.triangles,
            native.brep_len,
            raw_samples.triangles,
            raw_samples.brep_len,
            wit_samples.triangles,
            wit_samples.brep_len
        ),
        None => println!(
            "geometry: raw {} tri / {} B, WIT {} tri / {} B (native lane off: --features native-bench)",
            raw_samples.triangles,
            raw_samples.brep_len,
            wit_samples.triangles,
            wit_samples.brep_len
        ),
    }
    println!("n = {iterations} per lane (cold first iteration included)");
    println!();

    if let Some(native) = &native_samples {
        println!(
            "{:<20} {:>11} {:>11} {:>11} {:>11} {:>10}",
            "op", "native µs", "raw µs", "WIT µs", "raw−native", "WIT−raw"
        );
        println!("{}", "-".repeat(78));
        for op in OPS {
            let n = median(native.times.get(op).expect("native op"));
            let r = median(raw_samples.times.get(op).expect("raw op"));
            let w = median(wit_samples.times.get(op).expect("WIT op"));
            println!(
                "{:<20} {:>11.2} {:>11.2} {:>11.2} {:>+11.2} {:>+10.2}",
                op,
                n,
                r,
                w,
                r - n,
                w - r
            );
        }
        println!();
        println!(
            "{:<20} {:>13} {:>13} {:>13}",
            "share of 16.67 ms", "native", "raw", "WIT"
        );
        println!("{}", "-".repeat(62));
        for op in OPS {
            let n = median(native.times.get(op).expect("native op"));
            let r = median(raw_samples.times.get(op).expect("raw op"));
            let w = median(wit_samples.times.get(op).expect("WIT op"));
            println!(
                "{:<20} {:>12.2}% {:>12.2}% {:>12.2}%",
                op,
                n / FRAME_US * 100.0,
                r / FRAME_US * 100.0,
                w / FRAME_US * 100.0
            );
        }
    } else {
        println!(
            "{:<20} {:>12} {:>12} {:>12} {:>10}",
            "op", "raw µs", "WIT µs", "delta µs", "delta %"
        );
        println!("{}", "-".repeat(70));
        for op in OPS {
            let r = median(raw_samples.times.get(op).expect("raw op"));
            let w = median(wit_samples.times.get(op).expect("WIT op"));
            println!(
                "{:<20} {:>12.2} {:>12.2} {:>+12.2} {:>+9.1}%",
                op,
                r,
                w,
                w - r,
                (w - r) / r * 100.0
            );
        }
    }

    println!();
    println!("{}", conformance_line("raw", &raw));
    println!("{}", conformance_line("WIT", &wit));
    #[cfg(feature = "native-bench")]
    println!("{}", conformance_line("native", &OcctBackend::new()));

    Ok(())
}
