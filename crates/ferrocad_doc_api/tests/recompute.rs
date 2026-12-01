//! The scripted recompute: a feature's `execute` only records a request, so the
//! doorway runs the callback between passes.
//!
//! This is the loop the Python halves run inside their own `recompute()` (`ferrocad_py`
//! and `ferrocad_shell_pywasm` drain `Document::take_python_pending`). A JS page has no
//! core access, so the doorway drives it here from the same queue; these tests are the
//! host that installed a runner.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ferrocad_doc_api::{DocApi, PendingRunner};
use ferrocad_protocol::DocumentApi;
use serde_json::{Value, json};

/// The document registry is process-wide; these tests take turns with it.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

fn call(api: &DocApi, request: Value) -> Value {
    let answer = api.call(&request.to_string());
    serde_json::from_str(&answer).expect("a JSON response")
}

/// Register Part (so the feature has its defaults), empty the registry and open a
/// document.
fn boot() {
    ferrocad_part::register(Arc::new(ferrocad_occt::OcctBackend::new()));
    let mut registry = ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    for name in registry.names() {
        registry.close_document(&name);
    }
    registry.new_document(Some("Scripted"));
}

#[test]
fn a_feature_callback_runs_between_recompute_passes() {
    let _serial = serial();
    boot();

    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let api = DocApi::with_script_recompute(
        None,
        {
            let seen = Arc::clone(&seen);
            Arc::new(move |names: &[String]| {
                seen.lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .extend_from_slice(names);
            })
        },
    );

    let created = call(
        &api,
        json!({ "call": "create", "type": "Part::FeaturePython", "name": "Spring" }),
    );
    assert_eq!(created["ok"], true, "{created}");

    // The create already recomputed, which is what requested the callback; the script's
    // own recompute is where the request is run.
    let reply = call(&api, json!({ "call": "recompute" }));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        seen.lock().unwrap_or_else(|error| error.into_inner()).as_slice(),
        ["Spring"],
        "the callback runs once, and only the loop runs it"
    );
}

#[test]
fn a_callback_that_keeps_touching_its_object_is_refused() {
    let _serial = serial();
    boot();

    let rounds = Arc::new(AtomicUsize::new(0));
    let api: Arc<DocApi> = Arc::new_cyclic(|weak: &std::sync::Weak<DocApi>| {
        let weak = weak.clone();
        let rounds = Arc::clone(&rounds);
        let runner: PendingRunner = Arc::new(move |names: &[String]| {
            rounds.fetch_add(1, Ordering::Relaxed);
            let Some(api) = weak.upgrade() else {
                return;
            };
            // A proxy that rebuilds by touching itself requests another pass, forever.
            for name in names {
                let _ = api.call(&json!({ "call": "touch", "object": name }).to_string());
            }
        });
        DocApi::with_script_recompute(None, runner)
    });

    let created = call(
        &api,
        json!({ "call": "create", "type": "Part::FeaturePython", "name": "Loop" }),
    );
    assert_eq!(created["ok"], true, "{created}");

    let reply = call(&api, json!({ "call": "recompute" }));
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(
        reply["error"]
            .as_str()
            .unwrap_or_default()
            .contains("did not converge"),
        "{reply}"
    );
    assert_eq!(
        rounds.load(Ordering::Relaxed),
        64,
        "the bound is the Python halves' own 64 passes"
    );
}

#[test]
fn a_doorway_without_a_runner_never_calls_one() {
    let _serial = serial();
    boot();

    let api = DocApi::new();
    let created = call(
        &api,
        json!({ "call": "create", "type": "Part::FeaturePython", "name": "Parked" }),
    );
    assert_eq!(created["ok"], true, "{created}");
    // No runner: the request stays parked, which is the plain doorway's answer.
    let reply = call(&api, json!({ "call": "recompute" }));
    assert_eq!(reply["ok"], true, "{reply}");
}
