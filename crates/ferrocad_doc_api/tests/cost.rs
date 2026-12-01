//! What a document call costs, as a reference for the shared Python API.
//!
//! This prints timings rather than asserting them: the absolute numbers belong to the
//! machine, and a threshold in CI would fail on a busy runner. The point is to keep the
//! *relative* costs visible when a verb or a payload field is added — a whole document
//! payload is about 5 KB per object, so a call that fetches it to read one `Label` is
//! two orders of magnitude more expensive than one that asks for the header.
//!
//! ```sh
//! cargo test --release -p ferrocad_doc_api --test cost -- --ignored --nocapture
//! ```
//!
//! Measured on 2026-11-30 (Linux, release): `get` ≈ 3 µs, `object` header ≈ 5 µs,
//! `names` ≈ 2 µs, and the row-carrying verbs (`object`, `properties`, `document`) ≈
//! 60–80 µs for an `App::FeatureTest` (38 properties).

use std::time::Instant;

use ferrocad_doc_api::{DocApi, ops, payload, value};
use serde_json::{Value, json};

fn per_op(label: &str, n: u32, mut f: impl FnMut()) {
    let mut best = f64::MAX;
    for _ in 0..5 {
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        let us = start.elapsed().as_secs_f64() * 1e6 / f64::from(n);
        best = best.min(us);
    }
    println!("{label:32} {best:9.2} us/op");
}

#[test]
#[ignore = "prints timings; run with --release --ignored --nocapture"]
fn what_a_document_call_costs() {
    let mut document = ferrocad_core::Document::new();
    let id = document.add_object("W", "App::FeatureTest");
    for name in ["F", "G"] {
        ops::declare_property(&mut document, "W", "App::PropertyFloat", name, "Base", "", 0)
            .expect("declare");
        value::set_property_value(&mut document, "W", name, &json!(1.0)).expect("set");
    }
    let object = document.object(id).expect("the object");
    println!(
        "App::FeatureTest carries {} properties",
        object.properties.names().count()
    );

    let full = payload::object_value(object);
    let mut header = full.clone();
    if let Value::Object(map) = &mut header {
        map.remove("properties");
    }
    let mut stripped = full.clone();
    if let Value::Object(map) = &mut stripped {
        map.remove("state");
        map.remove("status");
    }
    let bytes = |value: &Value| serde_json::to_string(value).expect("json").len();
    println!(
        "object row: {} B (header only: {} B; without state/status: {} B, i.e. {} B saved)",
        bytes(&full),
        bytes(&header),
        bytes(&stripped),
        bytes(&full) - bytes(&stripped),
    );

    per_op("payload::object_value", 20000, || {
        std::hint::black_box(payload::object_value(object));
    });
    per_op("payload::property_rows", 20000, || {
        std::hint::black_box(payload::property_rows(object));
    });
    per_op("payload::value", 5000, || {
        std::hint::black_box(payload::value("W", &document));
    });

    {
        let mut registry = ferrocad_core::application()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for name in registry.names() {
            registry.close_document(&name);
        }
        registry.insert_document("Bench", document);
        let mut many = ferrocad_core::Document::new();
        for i in 0..50 {
            many.add_object(&format!("O{i}"), "App::FeatureTest");
        }
        registry.insert_document("Many", many);
    }
    let api = DocApi::new();
    for (label, request) in [
        (
            "call get",
            json!({"call": "get", "document": "Bench", "object": "W", "property": "F"}),
        ),
        (
            "call object (with rows)",
            json!({"call": "object", "document": "Bench", "object": "W"}),
        ),
        (
            "call object (header)",
            json!({"call": "object", "document": "Bench", "object": "W", "properties": false}),
        ),
        (
            "call properties",
            json!({"call": "properties", "document": "Bench", "object": "W"}),
        ),
        (
            "call names",
            json!({"call": "names", "document": "Bench"}),
        ),
        (
            "call document",
            json!({"call": "document", "document": "Bench"}),
        ),
        (
            "call document (50 objects)",
            json!({"call": "document", "document": "Many"}),
        ),
    ] {
        let request = request.to_string();
        per_op(label, 20000, || {
            std::hint::black_box(api.call(&request));
        });
    }
}
