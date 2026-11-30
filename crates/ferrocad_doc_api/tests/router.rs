//! The namespace router: a module's verbs behind the same doorway and envelope.
//!
//! The document half of this file is covered by `kernel.rs`; here the point is that a
//! registered namespace is dispatched, refused when unknown, and policed by its own
//! verb list — without this crate depending on the module that registered it.

use std::sync::Arc;

use ferrocad_doc_api::DocApi;
use ferrocad_doc_api::namespace::{self, NamespaceHandler, Verb};
use serde_json::{Value, json};

struct Echo;

impl NamespaceHandler for Echo {
    fn handle(&self, request: &Value) -> Result<Value, String> {
        match request.get("call").and_then(Value::as_str) {
            Some("echo") => {
                Ok(json!({ "echo": request.get("value").cloned().unwrap_or(Value::Null) }))
            }
            Some("write") => Ok(json!({ "wrote": true })),
            Some("broken") => Err("the echo namespace refused".to_string()),
            other => Err(format!("unknown call {other:?}")),
        }
    }

    fn verbs(&self) -> &'static [Verb] {
        const VERBS: [Verb; 3] = [
            Verb {
                name: "echo",
                writes: false,
            },
            Verb {
                name: "write",
                writes: true,
            },
            Verb {
                name: "broken",
                writes: false,
            },
        ];
        &VERBS
    }
}

fn call(api: &DocApi, request: Value) -> Value {
    serde_json::from_str(&api.call(&request.to_string())).expect("a JSON response")
}

#[test]
fn a_registered_namespace_is_dispatched() {
    namespace::register("echo", Arc::new(Echo));
    let api = DocApi::new();

    let reply = call(
        &api,
        json!({ "namespace": "echo", "call": "echo", "value": 3 }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"], json!({ "echo": 3 }));

    // A namespace's refusal is the doorway's refusal, with the same envelope.
    let broken = call(&api, json!({ "namespace": "echo", "call": "broken" }));
    assert_eq!(broken["ok"], false, "{broken}");
    assert_eq!(broken["error"], "the echo namespace refused");
}

#[test]
fn an_unknown_namespace_is_refused_with_the_known_ones() {
    namespace::register("echo", Arc::new(Echo));
    let api = DocApi::new();

    let reply = call(&api, json!({ "namespace": "nope", "call": "echo" }));
    assert_eq!(reply["ok"], false, "{reply}");
    let error = reply["error"].as_str().expect("an error string");
    assert!(error.contains("unknown namespace \"nope\""), "{error}");
    assert!(error.contains("doc") && error.contains("echo"), "{error}");
}

#[test]
fn the_policy_is_per_namespace() {
    namespace::register("echo", Arc::new(Echo));

    assert!(!namespace::is_write("echo", "echo"));
    assert!(namespace::is_write("echo", "write"));
    // ...and the document keeps its own list.
    assert!(namespace::is_write(namespace::DOC, "set"));
    assert!(!namespace::is_write(namespace::DOC, "document"));
    // An unknown namespace or verb is not a write; the request is refused anyway.
    assert!(!namespace::is_write("nope", "set"));
    assert!(!namespace::is_write("echo", "set"));
}

#[test]
fn a_request_without_a_namespace_still_means_the_document() {
    let api = DocApi::new();
    let reply = call(&api, json!({ "call": "nope" }));
    let error = reply["error"].as_str().expect("an error string");
    assert!(
        error.contains("unknown call"),
        "the document verbs answered, not the router: {error}"
    );
}
