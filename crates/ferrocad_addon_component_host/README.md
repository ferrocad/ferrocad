# ferrocad_addon_component_host

The Wasmtime component host for the WIT addon pilot. **Opt-in and desktop-only.**

The shipped addon host is `ferrocad_shell_wasm` on `wasmi` 2.0, which has no
component API; a feature toggle there would be dead code. This crate is a
separate host so the shipped `wasmi` path stays untouched and does not pay for
Wasmtime's component model.

## Feature

The crate is empty unless `component-model` is on:

```sh
cargo check -p ferrocad_addon_component_host
cargo check -p ferrocad_addon_component_host --features component-model
```

`component-model` enables the optional `wasmtime` dependency (51.0.0, features
`cranelift`, `runtime`, `std`, `component-model`). Neither crate is in
`default-members`, so a default workspace build does not compile them.

## The lifecycle model (the deliverable)

The shipped addon host has no generation/respawn: a trapped bundle leaves the
instance poisoned. This host provides the missing model:

- a trap drops the store and its resources, increments the generation, and the
  next call spawns a fresh instance;
- a `ShapeId` carries the host token, the instance generation and the guest
  arena id;
- `probe` rejects a handle from another host (`WrongHost`) and a handle from a
  previous generation (`StaleShape`) **before** it reaches the store.

The host token is why two hosts cannot accept each other's handles even when
both are at generation 1. This is the **same fix the audit proposes for the
kernel's `generation = 1` collision** in `ferrocad_occt_wasm_host::shape_id`;
the pilot validates it, and porting the token to the kernel is a separate, small
change.

**Retention is deliberate, not the drop model.** The host keeps each guest
`ResourceAny` in `shapes` until the instance retires; it does **not** implement a
per-handle drop (the kernel's `ShapeLease::drop`/`DropShape` path). A long-lived
instance therefore accumulates resources until it is retired. That
instance-lifetime retention is the pilot's simplification; per-handle release is
part of the remaining lifecycle work, not something this slice answers.

## Run the tests

Build the guest first, then:

```sh
sh crates/ferrocad_addon_component/build.sh
FERROCAD_COMPONENT_WASM=$PWD/target/ferrocad_addon_component.component.wasm \
  cargo test -p ferrocad_addon_component_host --features component-model
```

Without `FERROCAD_COMPONENT_WASM` the tests skip, so a bare `cargo test` stays
hermetic. The trap test is a **real guest trap**: `run("trap")` reaches the guest's
`panic!`, which the wasm target lowers to a trap; the host's `call` sees the
wasmtime error, retires, and increments the generation. It does not call
`retire()` directly. `Error` has a distinct `Trap` variant, so the test's
`Err(Error::Trap(_))` match pins the error kind, not merely "some error" — a
simulated retire would not produce it.

The tests cover: commands/run through the component, a guest trap retiring the
instance, a stale handle rejected after the respawn, a fresh handle served by
the new instance, and a handle from another host rejected.
