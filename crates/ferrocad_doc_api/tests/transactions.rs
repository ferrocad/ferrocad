//! Grouped transactions over the doorway: several writes, one undo step.
//!
//! `Doc.openTransaction`/`commitTransaction` map to the core's transaction stack; while a
//! group is open a write verb must join it instead of opening its own. A failed verb has
//! no savepoint, so it aborts the whole group rather than leaving a half-applied edit.

use std::sync::{Mutex, MutexGuard};

use ferrocad_core::{Document, application};
use ferrocad_doc_api::DocApi;
use serde_json::{Value, json};

/// The document registry is process-wide; these tests take turns with it.
static SERIAL: Mutex<()> = Mutex::new(());

fn call(api: &DocApi, request: Value) -> Value {
    let answer: Value =
        serde_json::from_str(&api.call(&request.to_string())).expect("a JSON response");
    answer
}

fn ok(api: &DocApi, request: Value) -> Value {
    let answer = call(api, request);
    assert_eq!(answer["ok"], true, "{answer}");
    answer["result"].clone()
}

fn setup() -> (MutexGuard<'static, ()>, DocApi) {
    let guard = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    {
        let mut registry = application()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for name in registry.names() {
            registry.close_document(&name);
        }
        registry.insert_document("Tx", Document::new());
        registry.set_active("Tx");
    }
    let api = DocApi::new();
    ok(
        &api,
        json!({ "call": "create", "type": "App::FeatureTest", "name": "W" }),
    );
    ok(
        &api,
        json!({ "call": "declare", "object": "W", "type": "App::PropertyFloat", "name": "F" }),
    );
    (guard, api)
}

fn header(api: &DocApi) -> Value {
    ok(api, json!({ "call": "document", "objects": false }))
}

fn float(api: &DocApi) -> f64 {
    ok(api, json!({ "call": "get", "object": "W", "property": "F" }))["value"]
        .as_f64()
        .expect("a number")
}

#[test]
fn a_group_is_one_undo_step_and_undo_redo_walk_it() {
    let (_guard, api) = setup();

    ok(&api, json!({ "call": "set", "object": "W", "property": "F", "value": 11.0 }));
    let before = header(&api)["undo_count"].as_u64().expect("a count");

    ok(&api, json!({ "call": "openTransaction", "name": "Pair" }));
    ok(&api, json!({ "call": "set", "object": "W", "property": "F", "value": 12.0 }));
    // The open group counts as one pending entry and does not grow per verb.
    let pending = header(&api)["undo_count"].as_u64().expect("a count");
    assert_eq!(pending, before + 1, "{pending} vs {before}");
    ok(&api, json!({ "call": "set", "object": "W", "property": "F", "value": 13.0 }));
    assert_eq!(
        header(&api)["undo_count"].as_u64().expect("a count"),
        pending
    );

    let committed = ok(&api, json!({ "call": "commitTransaction" }));
    assert_eq!(committed["committed"], true);
    let after = header(&api);
    assert_eq!(after["undo_count"].as_u64().expect("a count"), before + 1);
    assert_eq!(after["undo_names"][0], "Pair");
    assert_eq!(float(&api), 13.0);

    // One undo reverts both writes.
    assert_eq!(ok(&api, json!({ "call": "undo" }))["undone"], true);
    assert_eq!(float(&api), 11.0);
    assert_eq!(ok(&api, json!({ "call": "redo" }))["redone"], true);
    assert_eq!(float(&api), 13.0);
}

#[test]
fn abort_reverts_the_group_and_leaves_no_step() {
    let (_guard, api) = setup();

    let before = header(&api)["undo_count"].as_u64().expect("a count");
    ok(&api, json!({ "call": "openTransaction", "name": "Abort" }));
    ok(&api, json!({ "call": "set", "object": "W", "property": "F", "value": 3.0 }));
    assert_eq!(ok(&api, json!({ "call": "abortTransaction" }))["aborted"], true);
    assert_eq!(float(&api), 0.0);
    assert_eq!(
        header(&api)["undo_count"].as_u64().expect("a count"),
        before
    );

    // A verb that fails inside the group leaves it open; the caller's error path
    // decides, and the failure itself changed nothing.
    ok(&api, json!({ "call": "openTransaction", "name": "Bad" }));
    ok(&api, json!({ "call": "set", "object": "W", "property": "F", "value": 4.0 }));
    let failed = call(
        &api,
        json!({ "call": "set", "object": "W", "property": "Nope", "value": 1.0 }),
    );
    assert_eq!(failed["ok"], false, "{failed}");
    assert_eq!(float(&api), 4.0, "the earlier edit survives the failed verb");
    assert_eq!(
        ok(&api, json!({ "call": "commitTransaction" }))["committed"],
        true
    );
    assert_eq!(float(&api), 4.0);
}

#[test]
fn a_second_open_is_refused_and_undo_waits_for_the_group() {
    let (_guard, api) = setup();

    ok(&api, json!({ "call": "openTransaction", "name": "First" }));
    let second = call(&api, json!({ "call": "openTransaction", "name": "Second" }));
    assert_eq!(second["ok"], false, "{second}");
    assert!(
        second["error"]
            .as_str()
            .unwrap_or_default()
            .contains("already open"),
        "{second}"
    );

    let undo = call(&api, json!({ "call": "undo" }));
    assert_eq!(undo["ok"], false, "{undo}");
    assert!(
        undo["error"]
            .as_str()
            .unwrap_or_default()
            .contains("transaction is open"),
        "{undo}"
    );
    assert_eq!(ok(&api, json!({ "call": "abortTransaction" }))["aborted"], true);
}
