//! Per-op bench: Native OCCT / Wasmtime raw ABI / Wasmtime WIT, side by side.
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
//! Each op is measured on a **fixed input**, matching the earlier native/raw
//! table: `make_box` builds a 10 mm box; `fillet` fillets one edge of a box;
//! `fuse` unions a 10 mm and a 5 mm box; `tessellate` tessellates a plain box
//! (12 triangles); `save_shape` saves a plain box (~3.7 KB BRep). Ops that need
//! a shape build it untimed before the measurement.
//!
//! The raw and WIT columns run the **same** wasm OCCT build, so `WIT − raw` is
//! the controlled interface delta and is asserted to produce identical geometry.
//! The native column runs this checkout's native OCCT (a different version from
//! the wasm prefix), so `raw − native` is version- and machine-specific.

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
use ferrocad_geom::Tessellation;
#[cfg(feature = "component-model")]
use ferrocad_occt_wasm_abi as abi;
#[cfg(feature = "component-model")]
use ferrocad_occt_wasm_abi::WireDecode;
#[cfg(feature = "component-model")]
use ferrocad_occt_wasm_host_wit::{Error, KernelComponentHost, RawKernel};

#[cfg(feature = "native-bench")]
use ferrocad_geom::{ElementKind, GeometryBackend, TessellationOptions};
#[cfg(feature = "native-bench")]
use ferrocad_occt::OcctBackend;

#[cfg(feature = "component-model")]
const EDGE: &str = "Edge1";
#[cfg(feature = "component-model")]
const FRAME_US: f64 = 16_670.0; // 16.67 ms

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

#[cfg(feature = "component-model")]
fn run_raw(kernel: &mut RawKernel, iterations: usize) -> Result<Samples, Error> {
    let mut times = BTreeMap::new();
    let mut mesh = None;
    let mut brep = None;

    for _ in 0..iterations {
        let start = Instant::now();
        let a = kernel.make_box(10.0, 10.0, 10.0)?;
        record(&mut times, "make_box", micros(start));

        let start = Instant::now();
        let b = kernel.fillet(a, vec![EDGE.to_string()], 1.0)?;
        record(&mut times, "fillet", micros(start));

        let c = kernel.make_box(5.0, 5.0, 5.0)?; // setup, untimed
        let start = Instant::now();
        let d = kernel.fuse(b, c, 1e-6)?;
        record(&mut times, "fuse", micros(start));

        let e = kernel.make_box(10.0, 10.0, 10.0)?; // setup, untimed
        let start = Instant::now();
        let tessellated = kernel.tessellate(e, 0.2, 0.5, false)?;
        record(&mut times, "tessellate", micros(start));

        let f = kernel.make_box(10.0, 10.0, 10.0)?; // setup, untimed
        let start = Instant::now();
        let saved = kernel.save_shape(f)?;
        record(&mut times, "save_shape", micros(start));

        for id in [a, b, c, d, e, f] {
            kernel.drop_shape(id)?;
        }
        mesh = Some(tessellated.0);
        brep = Some(saved.0);
    }

    let (triangles, brep_len, brep) = summarize(&mesh, &brep);
    Ok(Samples { times, triangles, brep_len, brep })
}

#[cfg(feature = "component-model")]
fn run_wit(host: &mut KernelComponentHost, iterations: usize) -> Result<Samples, Error> {
    let mut times = BTreeMap::new();
    let mut mesh = None;
    let mut brep = None;

    for _ in 0..iterations {
        let start = Instant::now();
        let a = host.make_box(10.0, 10.0, 10.0)?;
        record(&mut times, "make_box", micros(start));

        let start = Instant::now();
        let b = host.fillet(a, vec![EDGE.to_string()], 1.0)?;
        record(&mut times, "fillet", micros(start));

        let c = host.make_box(5.0, 5.0, 5.0)?; // setup, untimed
        let start = Instant::now();
        let d = host.fuse(b, c, 1e-6)?;
        record(&mut times, "fuse", micros(start));

        let e = host.make_box(10.0, 10.0, 10.0)?; // setup, untimed
        let start = Instant::now();
        let tessellated = host.tessellate(e, 0.2, 0.5, false)?;
        record(&mut times, "tessellate", micros(start));

        let f = host.make_box(10.0, 10.0, 10.0)?; // setup, untimed
        let start = Instant::now();
        let saved = host.save_shape(f)?;
        record(&mut times, "save_shape", micros(start));

        for shape in [a, b, c, d, e, f] {
            host.drop_shape(shape)?;
        }
        let decoded =
            abi::Mesh::decode(&tessellated).map_err(|error| Error::Kernel(error.to_string()))?;
        mesh = Some(decoded.0);
        brep = Some(saved);
    }

    let (triangles, brep_len, brep) = summarize(&mesh, &brep);
    Ok(Samples { times, triangles, brep_len, brep })
}

#[cfg(feature = "native-bench")]
fn run_native(backend: &OcctBackend, iterations: usize) -> Result<Samples, ferrocad_geom::GeomError> {
    let mut times = BTreeMap::new();
    let mut mesh = None;
    let mut brep_bytes = None;

    let options = TessellationOptions {
        linear_deflection: Some(0.2),
        angular_deflection: 0.5,
        relative: false,
    };

    for _ in 0..iterations {
        let start = Instant::now();
        let a = backend.make_box(10.0, 10.0, 10.0)?;
        record(&mut times, "make_box", micros(start));

        let edges = backend.elements(&a, ElementKind::Edge);
        let edge = edges.into_iter().next().expect("a box has an edge");
        let start = Instant::now();
        let b = backend.fillet(&a, std::slice::from_ref(&edge), 1.0)?;
        record(&mut times, "fillet", micros(start));

        let c = backend.make_box(5.0, 5.0, 5.0)?; // setup, untimed
        let start = Instant::now();
        let d = backend.fuse(&b.shape, &c, 1e-6)?;
        record(&mut times, "fuse", micros(start));

        let e = backend.make_box(10.0, 10.0, 10.0)?; // setup, untimed
        let start = Instant::now();
        let mesh_value = backend.tessellate(&e, &options)?;
        record(&mut times, "tessellate", micros(start));

        let f = backend.make_box(10.0, 10.0, 10.0)?; // setup, untimed
        let start = Instant::now();
        let saved = backend.save_shape(&f);
        record(&mut times, "save_shape", micros(start));

        let _ = &d;
        mesh = Some(mesh_value);
        brep_bytes = Some(saved);
    }

    Ok(Samples {
        times,
        triangles: mesh.as_ref().map_or(0, |m| m.triangles.len() / 3),
        brep_len: brep_bytes.as_ref().map_or(0, Vec::len),
        brep: brep_bytes.unwrap_or_default(),
    })
}

#[cfg(feature = "component-model")]
fn summarize(mesh: &Option<Tessellation>, brep: &Option<Vec<u8>>) -> (usize, usize, Vec<u8>) {
    let mesh = mesh.as_ref().expect("at least one iteration");
    let brep = brep.as_ref().expect("at least one iteration");
    (mesh.triangles.len() / 3, brep.len(), brep.clone())
}

/// Raw and WIT run the same wasm build: geometry must be identical.
#[cfg(feature = "component-model")]
fn compare(raw: &Samples, wit: &Samples) -> Result<(), String> {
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

#[cfg(feature = "component-model")]
fn real_main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let raw_path = std::env::var("OCCT_WASM_MODULE")
        .unwrap_or_else(|_| "target/ferrocad_occt_wasm_wit.raw.wasm".to_string());
    let wit_path = std::env::var("OCCT_WASM_COMPONENT")
        .unwrap_or_else(|_| "target/ferrocad_occt_wasm_wit.component.wasm".to_string());
    let iterations: usize = std::env::var("BENCH_ITERS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);

    eprintln!("loading raw core module: {raw_path}");
    let raw_bytes = std::fs::read(&raw_path)?;
    let mut raw = RawKernel::from_bytes(&raw_bytes)?;

    eprintln!("loading WIT component:   {wit_path}");
    let wit_bytes = std::fs::read(&wit_path)?;
    let mut wit = KernelComponentHost::from_bytes(&wit_bytes)?;

    eprintln!("warming up ...");
    run_raw(&mut raw, 1)?;
    run_wit(&mut wit, 1)?;
    #[cfg(feature = "native-bench")]
    run_native(&OcctBackend::new(), 1)?;

    eprintln!("measuring {iterations} iteration(s) per lane ...");
    let raw_samples = run_raw(&mut raw, iterations)?;
    let wit_samples = run_wit(&mut wit, iterations)?;
    compare(&raw_samples, &wit_samples)?;

    #[cfg(feature = "native-bench")]
    let native_samples = Some(run_native(&OcctBackend::new(), iterations)?);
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
            raw_samples.triangles, raw_samples.brep_len, wit_samples.triangles, wit_samples.brep_len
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
        for op in ["make_box", "fillet", "fuse", "tessellate", "save_shape"] {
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
        for op in ["make_box", "fillet", "fuse", "tessellate", "save_shape"] {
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
        for op in ["make_box", "fillet", "fuse", "tessellate", "save_shape"] {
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
    Ok(())
}
