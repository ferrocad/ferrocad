//! Run the imported pilot component through Wasmtime's component model.
//!
//! This is deliberately a separate host from `ferrocad_occt_wasm_host`: the
//! production host does not enable `component-model`, and this spike is meant
//! to answer questions, not to become the production path.
//!
//! The host implements the one import (`document.call`) by echoing a small
//! envelope, then calls the component's exports in the same order the shell
//! would: commands, run, stage-meshes, tool-event, apply-interaction.

use anyhow::{Context, Result};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

wasmtime::component::bindgen!({
    path: "../wit-import",
    world: "addon",
});

#[derive(Default)]
struct HostState {
    calls: u32,
}

impl crate::ferrocad::addon_pilot::document::Host for HostState {
    fn call(&mut self, request: String) -> String {
        self.calls += 1;
        let echoed =
            serde_json::to_string(&request).unwrap_or_else(|_| "\"<unprintable>\"".to_string());
        format!(
            r#"{{"ok":true,"result":{{"echo":{echoed},"calls":{}}}}}"#,
            self.calls
        )
    }
}

/// Convert a Wasmtime 51 error into `anyhow` at the boundary.
///
/// Wasmtime 51's `Error` is not `std::error::Error` (and is not an `anyhow`
/// alias), so `?`/`Context` from `anyhow` do not apply directly.
fn wt<T>(result: wasmtime::Result<T>, what: &str) -> Result<T> {
    result.map_err(|error| anyhow::anyhow!("{what}: {error}"))
}

/// The getter shape `add_to_linker` expects. A named function item, rather
/// than an inline closure, gives the generated generic `D` a concrete type.
fn host_state(state: &mut HostState) -> &mut HostState {
    state
}

fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .context("usage: host <component.wasm>")?;
    let engine = Engine::default();
    let component = wt(
        Component::from_file(&engine, &path),
        "load component",
    )?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wt(
        Addon::add_to_linker::<HostState, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            host_state,
        ),
        "link the addon imports",
    )?;

    let mut store = Store::new(&engine, HostState::default());
    let addon = wt(
        Addon::instantiate(&mut store, &component, &linker),
        "instantiate the addon component",
    )?;

    let api = addon.ferrocad_addon_pilot_api();

    let commands = wt(api.call_commands(&mut store), "commands")?;
    println!("commands: {commands:?}");

    let ran = wt(api.call_run(&mut store, "pilot"), "run")?;
    println!("run(\"pilot\") = {ran}");

    let have = vec!["Box".to_string()];
    let meshes = wt(
        api.call_stage_meshes(&mut store, &have),
        "stage_meshes",
    )?;
    println!("stage_meshes: {} mesh(es)", meshes.len());
    if let Some(mesh) = meshes.first() {
        println!(
            "  positions={} triangles={} parts={:?}",
            mesh.positions.len(),
            mesh.triangles.len() / 3,
            mesh.parts
        );
    }

    let event = crate::exports::ferrocad::addon_pilot::api::PointerEvent {
        kind: "move".to_string(),
        x: 10.0,
        y: 20.0,
        world_point: crate::exports::ferrocad::addon_pilot::api::Point {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        },
    };
    let step = wt(
        api.call_tool_event(&mut store, &event),
        "tool_event",
    )?;
    println!(
        "tool_event: {} item(s), completed={}",
        step.items.len(),
        step.completed
    );

    let answer = wt(
        api.call_apply_interaction(&mut store, r#"{"call":"names"}"#),
        "apply_interaction",
    )?;
    println!("apply_interaction: {answer}");
    println!("document calls observed: {}", store.data().calls);

    Ok(())
}
