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
//! Measured on 2026-12-01 (Linux, release): after Phase 3 every document is the shared
//! class, so these are the numbers a browser script sees. `doc.Objects` for one object is
//! 11.3 µs (the old native projection rebuilt the whole payload, ≈ 650–730 µs),
//! `doc.getObject` 9.9 µs, a property read 18.2 µs and a label 19.1 µs; a write is 36.7 µs
//! on this flat property (a geometry write carries the recompute). `doc.UndoCount` is
//! 11.0 µs since the `document` verb grew `objects: false` (it was 188 µs when the verb
//! rendered every object's property rows). `json.dumps`/`json.loads` are measured
//! separately because they are what `dispatch` avoids.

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
bench("raw dispatch get", lambda: ferrocad.dispatch({"call": "get", "document": "Bench", "object": "W", "property": "F"}), 2000)
bench("obj.F shared", lambda: o.F, 2000)
bench("write obj.F shared", lambda: setattr(o, "F", 1.0), 500)
bench("obj.Label shared", lambda: o.Label, 2000)
bench("doc.Objects (1 object)", lambda: d.Objects, 500)
bench("doc.getObject", lambda: d.getObject("W"), 500)
bench("doc.UndoCount", lambda: d.UndoCount, 500)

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
