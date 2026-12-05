//! Host lifecycle tests on the echo fixture.
//!
//! These run in seconds: the fixture is 23 KB and has no OCCT, so this is the
//! routine check for trap retirement, respawn, and stale/foreign handles. The
//! OCCT bench host's `bench_ops` run is the slow, geometry-checked measurement.
#![cfg(feature = "component-model")]

use ferrocad_geom_wasm_host::Error;
use ferrocad_geom_wasm_host::echo::EchoHost;

/// Checked in by `fixtures/echo/build.sh`; a missing file is a compile error.
const ECHO: &[u8] = include_bytes!("../fixtures/echo/echo.component.wasm");

fn host() -> EchoHost {
    EchoHost::from_bytes(ECHO).expect("load the echo fixture")
}

#[test]
fn a_normal_call_and_drop_release_the_guest_resource() {
    let mut host = host();
    assert_eq!(host.live_count().expect("live_count"), 0);

    let lease = host.make_shape(7).expect("make_shape");
    assert_eq!(host.live_count().expect("live_count"), 1);
    assert_eq!(host.shape_id(lease).expect("shape_id"), 7);

    host.drop_shape(lease).expect("drop_shape");
    // The guest destructor ran: the live count is back to zero, not just a
    // host map entry removed.
    assert_eq!(host.live_count().expect("live_count"), 0);
    assert!(matches!(host.shape_id(lease), Err(Error::StaleShape)));
}

#[test]
fn a_trap_retires_the_instance_and_a_pre_respawn_handle_is_stale() {
    let mut host = host();
    let generation = host.generation();
    let lease = host.make_shape(1).expect("make_shape");

    assert!(matches!(host.trap(), Err(Error::Trap(_))));
    assert_eq!(
        host.generation(),
        generation + 1,
        "a trap bumps the generation"
    );

    // The pre-respawn handle is rejected before it reaches the new store.
    assert!(matches!(host.shape_id(lease), Err(Error::StaleShape)));

    // The next call respawns and serves.
    let fresh = host.make_shape(2).expect("respawned make_shape");
    assert_eq!(host.shape_id(fresh).expect("shape_id after respawn"), 2);
    assert_eq!(host.live_count().expect("live_count"), 1);
}

#[test]
fn a_handle_from_another_host_is_refused() {
    let mut first = host();
    let mut second = host();
    let lease = first.make_shape(1).expect("make_shape");

    // Same generation, different token: WrongHost, not StaleShape.
    assert!(matches!(second.shape_id(lease), Err(Error::WrongHost)));
    // The owning host still works.
    assert_eq!(first.shape_id(lease).expect("owner shape_id"), 1);
}
