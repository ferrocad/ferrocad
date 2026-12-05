//! The pilot's deliverable: a trap retires the instance, the next call
//! respawns it, and an old resource handle is rejected before it can reach the
//! new store.
//!
//! The component is built by `crates/ferrocad_addon_component/build.sh` and
//! passed through `FERROCAD_COMPONENT_WASM`; without it the test skips, so a
//! bare `cargo test` stays hermetic.
#![cfg(feature = "component-model")]

use ferrocad_addon_component_host::{ComponentAddonHost, Error};

fn component() -> Option<Vec<u8>> {
    let path = std::env::var("FERROCAD_COMPONENT_WASM").ok()?;
    Some(std::fs::read(path).expect("the pilot component"))
}

/// The doorway the guest calls. The verbs stay JSON; this answers the same
/// envelope the real document API does.
fn document(_request: &str) -> String {
    r#"{"ok":true,"result":{"names":[]}}"#.to_string()
}

#[test]
fn a_trap_retires_and_a_new_instance_serves() {
    let Some(bytes) = component() else {
        eprintln!("FERROCAD_COMPONENT_WASM is unset: skipping the component lifecycle test");
        return;
    };
    let mut host = ComponentAddonHost::open(&bytes, document).expect("the component instantiates");

    assert_eq!(host.commands().expect("commands").len(), 1);
    assert!(host.run("pilot").expect("run"));

    let shape = host.make_shape(42).expect("a shape handle");
    assert_eq!(host.probe(shape).expect("a live handle"), 42);

    let generation = host.generation();
    // `run("trap")` reaches the guest's `panic!`, which the wasm target lowers
    // to a trap. The host sees the wasmtime error and retires; this is not a
    // host-side simulated `retire()` call.
    match host.run("trap") {
        Err(Error::Trap(_)) => {}
        other => panic!("expected a guest trap, got {other:?}"),
    }
    assert!(
        host.generation() > generation,
        "a trap retires the instance"
    );
    assert_eq!(host.probe(shape), Err(Error::StaleShape));

    // The next call spawns a fresh instance: the new handle works and the old
    // one stays stale.
    let fresh = host.make_shape(7).expect("a new handle");
    assert_eq!(host.probe(fresh).expect("the new instance serves"), 7);
    assert_eq!(host.probe(shape), Err(Error::StaleShape));
    assert!(host.run("pilot").expect("the new instance runs"));
}

#[test]
fn a_handle_from_another_host_is_refused() {
    let Some(bytes) = component() else {
        eprintln!("FERROCAD_COMPONENT_WASM is unset: skipping the component lifecycle test");
        return;
    };
    let mut first = ComponentAddonHost::open(&bytes, document).expect("the first host");
    let second = ComponentAddonHost::open(&bytes, document).expect("the second host");

    let shape = first.make_shape(1).expect("a shape handle");
    assert_eq!(second.probe(shape), Err(Error::WrongHost));
}
