# `ferrocad_geom_wasm_host` — the backend-neutral geometry host

`WasmGeometryHost` runs any component that exports `ferrocad:geometry@0.1.0`
and exposes it as a `ferrocad_geom::GeometryBackend`. It depends on neither OCCT
nor the OCCT wire ABI, so an OCCT, Truck, Fornjot or test component is
interchangeable.

`publish = false`; `component-model` is opt-in; the crate is a workspace member
but not a default member.

## Wiring

Slice 1's WIT surface is wired through the trait: `make_box`, `save_shape`,
`load_shape`, `fillet`, `fuse`, `place`, `moved`, `transform_geometry`,
`bounds`, `mass_properties`, `shape_tolerance`, `is_edge_degenerate`,
`tessellate_binary`, `elements`, `resolve`, `capabilities`. Every other trait
method keeps its `UnsupportedOperation` default; `cut` is implemented explicitly
as unsupported because the trait gives it no default.

`tessellate_binary` returns the kernel's binary `Tessellation` body, which the
host decodes with the neutral codec in `ferrocad_geom`.

## Capabilities

`capabilities()` intersects the guest's `capability-set` with the WIT surface:
`FILLET`, `TESSELLATION`, `TOPOLOGY`. `BOOLEANS` is masked because the bit covers
difference as well as union and `cut` is not wired; `CHAMFER` is masked because
no WIT op exposes it. A caller never sees a capability whose operation would
answer `UnsupportedOperation`.

## Deferred drops

`Shape` is cheaply cloneable and can be dropped on any thread. A `HostShape`
clone shares an `Arc<LeaseHandle>`; the **last** clone pushes its lease onto a
small queue, and a drop never takes the store lock. The host drains the queue at
the start of its next call and skips a lease whose token/generation is not
current, so a pre-retire id cannot release a resource in the respawned instance
(ids restart at 1 after retirement).

## `elements` and sub-shape views

Slice 1 has no resource fanout, so `elements` returns names only. The host wraps
each name as a lightweight sub-shape view (parent lease + name) instead of
resolving every name into a resource. `is_degenerate` understands the view;
operations that need an owned resource reject it with `Error::SubShape`. Slice 2
fanout replaces this when it lands.

## Tests

```sh
# Fast: fake geometry component, no OCCT.
cargo test -p ferrocad_geom_wasm_host --features component-model

# Regenerate the checked-in fixtures when their WIT or guest changes.
sh crates/ferrocad_geom_wasm_host/fixtures/geometry/build.sh
sh crates/ferrocad_geom_wasm_host/fixtures/echo/build.sh
```

- `tests/geometry_contract.rs` (7): capability intersection, unwired ops,
  wired round trip, trap retirement, deferred drop, clone retention, and the
  stale-drop generation guard.
- `tests/lifecycle.rs` (3): the echo fixture's resource/trap/host-identity model.

Both components are checked in, so the tests need no wasm toolchain; the suite
runs in ~0.02 s after the one-time build.

## Proven / not

**Proven:** the generic host drives the Slice 1 world through the trait, masks
unwired capabilities, and defers drops safely across a respawn without
deadlocking or crossing generations.

**Not:** resource fanout, a worker thread, the browser component path, and
grading this host against the OCCT component's per-op cost. The OCCT parity and
bench suite stays in `ferrocad_occt_wasm_host_wit`.
