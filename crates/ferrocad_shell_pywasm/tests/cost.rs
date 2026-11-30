//! What the shared Python API costs in the browser's interpreter (RustPython).
//!
//! Companion to `ferrocad_doc_api/tests/cost.rs`, which prices the doorway itself.
//! Here the whole Python path is measured: `json.dumps` of the request, the doorway,
//! `json.loads` of the response, and the class wrapper — that is where a shared-class
//! property read spends its time.
//!
//! ```sh
//! cargo test --release -p ferrocad_shell_pywasm --test cost -- --ignored --nocapture
//! ```
//!
//! Measured on 2026-11-30 (Linux, release): a shared property read is ≈ 9 µs against
//! ≈ 0.4 µs for the native attribute. `json.dumps`/`json.loads` are measured separately
//! because they are what `dispatch` avoids — through `call` the same read cost ≈ 32 µs.
//! `Objects` is the interesting reversal: the shared class asks for names (≈ 7 µs),
//! while the native facade rebuilds the whole document payload (≈ 0.7 ms per call even
//! for one object).

use std::sync::MutexGuard;

use ferrocad_core::Document;
use serde_json::Value;

/// The registry is process-wide; this binary has one test, but the harness runs
/// binaries in parallel processes, so it still starts from a known state.
fn clear_registry() {
    let mut registry = ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    for name in registry.names() {
        registry.close_document(&name);
    }
}

fn many_document() -> Document {
    let mut document = Document::new();
    for i in 0..50 {
        document.add_object(&format!("O{i}"), "App::FeatureTest");
    }
    document
}

const SCRIPT: &str = r#"
import json
import time
import ferrocad
from FreeCAD._shared import Document as SharedDocument

d = FreeCAD.ActiveDocument
o = d.addObject("App::FeatureTest", "W")
o.addProperty("App::PropertyFloat", "F")
o.F = 1.0
d.recompute()
s = SharedDocument("Bench")
so = s.getObject("W")

def bench(label, fn, n):
    best = 1e9
    for _ in range(5):
        t0 = time.perf_counter()
        for _ in range(n):
            fn()
        best = min(best, (time.perf_counter() - t0) * 1e6 / n)
    print("%-30s %9.2f us/op" % (label, best))

bench("loop overhead (noop)", lambda: None, 20000)
bench("json.dumps (small)", lambda: json.dumps({"call": "get"}), 5000)
bench("json.loads (small)", lambda: json.loads('{"a": 1, "b": "x"}'), 5000)
bench("raw call get", lambda: ferrocad.call('{"call":"get","document":"Bench","object":"W","property":"F"}'), 2000)
bench("sobj.F shared", lambda: so.F, 2000)
bench("obj.F native", lambda: o.F, 2000)
bench("write obj.F native", lambda: setattr(o, "F", 1.0), 500)
bench("write sobj.F shared", lambda: setattr(so, "F", 1.0), 500)
bench("sobj.Label shared", lambda: so.Label, 2000)
bench("obj.Label native", lambda: o.Label, 2000)
bench("shr.Objects (1 object)", lambda: s.Objects, 500)
bench("shr.getObject", lambda: s.getObject("W"), 500)
bench("doc.Objects native (1 object)", lambda: d.Objects, 50)

ms = SharedDocument("Many")
best = 1e9
for _ in range(5):
    t0 = time.perf_counter()
    for _ in range(20):
        ms.Objects
    best = min(best, (time.perf_counter() - t0) * 1000.0 / 20)
print("%-30s %9.2f ms/call" % ("shared Objects (50 objects)", best))
"#;

#[test]
#[ignore = "prints timings; run with --release --ignored --nocapture"]
fn what_the_shared_classes_cost_in_the_browser() {
    let _guard: MutexGuard<'static, ()> = {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        SERIAL.lock().unwrap_or_else(|error| error.into_inner())
    };
    clear_registry();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            {
                let mut registry = ferrocad_core::application()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                registry.insert_document("Bench", Document::new());
                registry.insert_document("Many", many_document());
                registry.set_active("Bench");
            }
            let answer = host.call("evaluate", &[SCRIPT]).expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            print!("{}", answer["output"].as_str().unwrap_or_default());
            assert_eq!(answer["ok"], true, "{answer}");
        })
        .expect("thread")
        .join()
        .expect("join");
}
