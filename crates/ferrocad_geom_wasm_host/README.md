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
`tessellate_binary`, `elements`, `resolve`, `capabilities`. Slice 2 adds
`shape_hash`, `is_valid`, `element_kind`, `count_sub_shapes`, and the
`sub_shapes` fanout. Every other trait method keeps its `UnsupportedOperation`
default; `cut` is implemented explicitly as unsupported because the trait gives
it no default.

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

## `elements`, sub-shape views, and fanout

`GeometryBackend::elements` returns names and wraps each as a lightweight
sub-shape view (parent lease + name) instead of resolving every name into a
resource. `is_degenerate` understands the view; operations that need an owned
resource reject it with `Error::SubShape`.

`WasmGeometryHost::sub_shapes(shape, kind)` is the additive fanout surface: the
same enumeration, but one owned guest resource per element. It is an inherent
method rather than a trait override because `GeometryBackend::elements` already
carries handles (as views) and the cheap-name path should stay cheap. Slice 2's
`elements -> list<string>` and `sub-shapes -> list<shape>` therefore coexist for
a side-by-side grade.

## Cheap queries and fanout (Slice 2, 2026-12-05)

Release builds, this machine; medians. The fast fixture is synthetic
(`make_box(dx, …)` reads `dx` as the face count), so it isolates WIT + host
handle + drain scaling. `lifecycle` is sub-shapes call + drop + the drain at the
next call.

```text
N      elements us   sub-shapes us   drain us   lifecycle us
12           8.45            5.73        3.96          11.66
64          48.05           31.02       16.17          61.37
256        178.66          146.93       73.56         226.48
1024       467.66          528.62      383.58        1146.87
```

OCCT component, same build, medians of 20. `elements` includes the OCCT
sub-shape extraction; `delta` is the resource-fanout cost on top of it.

```text
solid   kind    N   elements us  sub-shapes us  delta us  drain us  lifecycle us
box     Face    6         7.33           7.40      0.07      2.99         14.79
box     Edge   12        13.10          15.46      2.37      4.50         19.56
fillet  Face    7         6.34           5.48     -0.86      2.51         10.05
fillet  Edge   15        12.74          15.11      2.36      3.67         17.19
fused   Face   14        13.52           9.61     -3.91      3.37         15.56
fused   Edge   31        22.43          22.81      0.38      6.31         32.83
```

**Read:** at realistic CAD cardinalities the fanout delta is within measurement
noise (±4 µs) and the drop burst is 2.5–6.3 µs, so `list<shape>` is safe for the
measured topologies. The synthetic 1024-handle case shows the failure mode: a
0.38 ms drain burst (2.3 % of a 16.67 ms frame) and a 1.15 ms call+drain
lifecycle (6.9 %). An op that can return thousands of handles should stream or
cap them rather than fan out in one call.

Absolute timings are machine- and OCCT-version-specific; only same-run
comparisons transfer.

## Tests

```sh
# Fast: fake geometry component, no OCCT.
cargo test -p ferrocad_geom_wasm_host --features component-model

# Regenerate the checked-in fixtures when their WIT or guest changes.
sh crates/ferrocad_geom_wasm_host/fixtures/geometry/build.sh
sh crates/ferrocad_geom_wasm_host/fixtures/echo/build.sh
```

- `tests/geometry_contract.rs` (9): capability intersection, unwired ops,
  wired round trip, trap retirement, cross-host rejection, cheap queries and
  fanout, deferred drop, clone retention, and the stale-drop generation guard.
- `tests/lifecycle.rs` (3): the echo fixture's resource/trap/host-identity model.
- `examples/bench_fanout.rs`: the N ∈ {12, 64, 256, 1024} table above.

Both components are checked in, so the tests need no wasm toolchain; the suite
runs in ~0.02 s after the one-time build.

## Proven / not

**Proven:** the generic host drives the Slice 1 and Slice 2 worlds through the
trait, masks unwired capabilities, defers drops safely across a respawn, and
keeps resource fanout within noise at realistic CAD cardinalities.

**Not:** a worker thread, the browser component path, and grading this host
against the OCCT component's per-op cost. The OCCT parity and bench suite stays
in `ferrocad_occt_wasm_host_wit`.
