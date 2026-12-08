# `ferrocad_occt_wasm_host_wit` — WIT vs raw at the OCCT kernel

An experimental host that runs the OCCT kernel through a **WIT component** and
compares it, op by op, with the shipped **raw ABI** (`alloc`/`dealloc`/`invoke`).

`publish = false`; `component-model` is opt-in; the crate is a workspace member
but not a default member.

## What it answers

The audit's open question was *"is WIT fast enough at the kernel?"* — the
resource-fanout and payload concerns were arguments, not measurements. This
bench measures the per-op interface delta on real OCCT ops, from the same
build:

```text
make_box → fillet(Edge1, r = 1) → fuse(5 mm box) → tessellate → save_shape
```

Both columns run the same OCCT code and the same in-guest wire codec
(`dispatch`); the delta is the **transport**: `alloc` + linear-memory copy vs
canonical-ABI lifting and lowering. The raw column is an in-process
core-module host, not the shipped `OcctWasmBackend` (which adds a worker
thread); the worker cost is a separate question and is excluded on purpose.

## Result (2026-12-04, this machine; per-op, n = 20 medians)

Each op is measured on a **fixed input**, matching the earlier native/raw table:
`make_box`, `tessellate`, and `save_shape` use a 10 mm box (12 triangles,
2545-byte BRep), `fillet` uses one edge of that box, `fuse` unions a 10 mm and a
5 mm box. The raw and WIT columns run the **same** wasm OCCT build; the native
column runs this checkout's native OCCT (8.0.1, versus the wasm prefix's 8.0.2),
so `raw − native` is version- and machine-specific.

```text
op                     native µs      raw µs      WIT µs  raw−native    WIT−raw
make_box                   52.96       56.27       59.31       +3.31      +3.04
fillet                    1336.32     1943.91     1964.11     +607.59     +20.20
fuse                      8503.36    13834.23    13665.27    +5330.88    −168.96
tessellate                 686.15      909.30      874.27     +223.15     −35.03
save_shape                 229.33      376.72      370.95     +147.40      −5.78

share of 16.67 ms    native        raw        WIT
make_box              0.32%      0.34%      0.36%
fillet                8.02%     11.66%     11.78%
fuse                 51.01%     82.99%     81.98%
tessellate            4.12%      5.45%      5.24%
save_shape            1.38%      2.26%      2.23%
```

All three lanes produced the **same geometry** (12 triangles, 2545-byte BRep);
the bench asserts raw and WIT are byte-identical before timing.

**Read:** the `WIT − raw` delta is within ±4 % — noise on the OCCT-dominated
ops. The large `raw − native` column is the wasm/OCCT cost, not WIT. On this
box, `fuse` dominates the frame in every lane.

Absolute numbers are machine-, input- and OCCT-version-specific and differ from
the earlier external native/raw table (different box, machine, and a 3.7 KB
BRep); only the same-run `WIT − raw` delta transfers.

> An earlier chained variant (one shape → fillet → fuse → tessellate/save the
> fused result) gave a 70-triangle / 14 316-byte mesh and the same conclusion
> (`WIT − raw` +1.8 % to +5.3 %, `tessellate` −1.7 %). The per-op protocol above
> is the one that lines up with the native/raw table's labels.

## Slice 1: the product geometry world (`ferrocad:geometry`)

The locked product contract lives at
`crates/ferrocad_geom_wit/wit/geometry.wit`
(see `docs/project/research/wit-geometry-contract.md`). Slice 1 implements:

- **Guest** `crates/ferrocad_occt_wasm/src/geometry_wit.rs` (feature
  `geometry-wit`), calling the typed `OcctBackend` directly rather than
  `dispatch`, so it can map `FailureKind`/`InvalidReason` onto the WIT `error`
  variant. `tessellate-binary` returns the kernel `encode_tessellation` body
  with part topology (not the addon `stage_meshes` FCMB rows).
- **Parity suite** `tests/geometry.rs`: drives
  `ferrocad_geom_wasm_host::WasmGeometryHost` through `GeometryBackend`, so the
  OCCT component is validated against the actual generic host. There is no
  parallel host copy in this crate.

```sh
sh crates/ferrocad_occt_wasm_host_wit/build-geometry.sh
sh crates/ferrocad_occt_wasm_host_wit/gate-geometry.sh  # wrapper 0 imports, inner 2 intrinsics

# Parity / error tests. Opt-in: one raw compile + one shared component compile.
FERROCAD_GEOMETRY_WASM=1 \
  cargo test -p ferrocad_occt_wasm_host_wit --features component-model \
  --test geometry -- --test-threads=1
```

Re-validated 2026-12-05 (3/3) through the generic host: byte-identical
tessellation and BRep against the raw host, matching
bounds/mass/tolerance/elements/resolve/degeneracy, `FailureKind` mapping
(`EdgeNotOnShape`, `NonPositiveValue`, `EmptySelection`), and `WrongHost` via
`WasmGeometryHost::validate`. `UnresolvableElement` and the invalid-BRep
variant are no longer reachable through the trait signatures (`is_degenerate`
takes a resolved handle; `load_shape` is `Option`-shaped), so those two reasons
remain guest-internal. The compiled component is shared across the tests with a
`OnceLock`, so the suite pays one Cranelift compile, not one per test.

The same harness also runs **tier 2** (`run_bench`): the shared 18-case chain
benchmark from `ferrocad_occt_conformance`, pinned by `WIT_BENCH_BASELINE`. The
`wasm-wit` CI job builds the component (`gate-geometry.sh`) and runs both tiers
through `WasmGeometryHost`, so the door the shell is moving to is graded on the
same contract as native and the raw host (18 / 18 on all three).

## Fanout bench (Slice 2)

`examples/bench_fanout.rs` drives the same component through
`WasmGeometryHost` and measures `elements` (names) vs `sub-shapes` (owned
handles) on a 10 mm box, a filleted box, and a fused higher-topology solid,
including the deferred-drop burst on the next call. Release, median of 20: the
fanout delta is within ±4 µs (N ≤ 31) and the drain is 2.5–6.3 µs. The tables
and the synthetic 1024-handle scaling limit are in
[`wit-geometry-contract.md`](../../docs/project/research/wit-geometry-contract.md) §10.

```sh
cargo run --release -p ferrocad_occt_wasm_host_wit \
    --features component-model --example bench_fanout
```

## The control: `tessellate` is in the world

The original plan was to call `tessellate` through the raw export in *both*
columns. That is impossible: a component's exports are only the world's
exports, so a component instance cannot reach the inner core module's raw
`invoke`. `tessellate` is therefore in the WIT world, and cross-column
agreement is the control — it is OCCT-dominated (~2.2 ms), so agreement on the
mesh and the timing shows the two instances ran the same OCCT work.

This is a bench world, not the product boundary. The product WIT world would
still keep the real mesh payload on the raw boundary (the audit's
mesh-native/derived distinction).

## Two artifacts, one crate

- `target/ferrocad_occt_wasm_wit.raw.wasm` — the shipped ABI, no `guest-wit`.
- `target/ferrocad_occt_wasm_wit.component.wasm` — the same crate with the
  bench world, componentized.

The WIT guest's core module **imports** the component-internal
`[export]…/[resource-new]*` and `[resource-drop]*` intrinsics (the exported
resource needs them), so it cannot be instantiated as a plain core module and
the raw column cannot load it. The raw column therefore loads the no-feature
build of the same crate. Both are the same OCCT code and version.

## Resource lifecycle

`resource shape` releases its arena slot on drop (`drop_shape`). This is the
kernel's real release semantics, deliberately different from the addon pilot's
instance-lifetime retention: the host calls `ResourceAny::resource_drop` after
each op that consumes a shape, and the create/drop loop above measures that
path.

## Fast lifecycle fixture (moved)

The OCCT bench takes minutes to Cranelift-compile, which is useless for routine
lifecycle tests. The 23 KB echo component and its lifecycle tests now live in
`ferrocad_geom_wasm_host` (`fixtures/echo`, `tests/lifecycle.rs`), where they
guard the generic host's deferred-drop and trap machinery. The OCCT parity
suite here does not use them.

## Build, run, gate

```sh
# Build the raw module + the component (needs the wasm OCCT toolchain and
# wasm-tools; reuses the browser build's cached C++ objects by default).
sh crates/ferrocad_occt_wasm_host_wit/build.sh

# Import gate: raw module import-free, wrapper import-free, inner $main only
# the resource intrinsics, no `stage-meshes` export.
sh crates/ferrocad_occt_wasm_host_wit/gate.sh

# The bench (release: the host glue is in the timed path). `native-bench`
# adds the native OCCT column and links the native backend.
cargo run --release -p ferrocad_occt_wasm_host_wit --example bench_ops \
    --features component-model,native-bench
```

Environment overrides: `OCCT_WASM_MODULE` (raw), `OCCT_WASM_COMPONENT` (WIT),
`BENCH_ITERS` (default 20).

## Import policy and gate result (measured)

- **raw module**: 0 imports — freestanding, the shipped ABI.
- **inner `$main`** of the component: 2 imports, both
  `[export]…/[resource-*]` intrinsics.
- **component wrapper**: 0 component-scope imports — the kernel world is
  export-only, so `wasm-tools component new` needs no WASI adapter and the
  component has no host-facing import.
- **`stage-meshes`**: absent from the world (the mesh body stays raw).

## What is proven / not

**Proven:** the kernel component builds, instantiates, and returns the same
geometry as the raw path; the resource drop really releases the arena slot; the
WIT interface adds single-digit percent on real ops.

**Not proven / not attempted:** whether the product installs this boundary (the
audit's re-scope); the worker-thread cost of a production WIT host; the browser
component path (`jco` or equivalent); per-op numbers for the full op registry
(this bench is the controlled five-op set).

## Caveats

- Absolute µs are machine- and mesh-specific and differ from the earlier
  external raw bench; the comparable quantity is the **in-process delta**, not
  the absolute.
- The first Cranelift compile of the two ~30 MB modules takes minutes; the AOT
  cache is best-effort.
- `make_box+drop` is a ~50 µs measurement, so its sign is within noise across
  runs; treat it as parity, not a win.
