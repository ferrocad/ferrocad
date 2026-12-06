# Geometry WIT contract (Slice 1, locked 2026-12-04)

Status: **locked and implemented (Slice 1, 2026-12-04)**. Grounded in the real trait
(`crates/ferrocad_geom/src/lib.rs`, `trait GeometryBackend`), its error
classification (`FailureKind` / `InvalidReason`), and its DTOs (`Tessellation`,
`Placement`, `Matrix4`). The bench world
(`crates/ferrocad_occt_wasm/wit/bench.wit`) is the proven five-op subset; this
is the product-shaped contract to implement next.

Measured result that motivates the shape of the contract: WIT vs raw is a wash
(`WIT − raw` within ±4 %), so this is about correctness, topology and
ergonomics, not speed.

## 1. Locked decisions

| # | Decision | Choice |
| --- | --- | --- |
| 1 | Mesh topology | `tessellate-binary` (`list<u8>` `FCMB`) only; no typed `mesh` in Slice 1 |
| 2 | History / lineage | Host-side only; ops return `shape`; element lookup via `elements`/`resolve` |
| 3 | Placement vs baking | Expose `place`, `moved` (location-only) and `transform-geometry` (baked) |
| 4 | Boolean tolerance | Expose `tolerance: f64` (`0` default, `>0` fuzzy, `<0` `AUTO_FUZZY`) |
| 5 | Sub-shape fanout | `list<string>` names (`Edge1`), no `list<borrow<shape>>` in Slice 1 |

## 2. Trait facts that fix the parameter types

- `place(&Shape, &Placement)` and `moved(&Shape, &Placement)`;
  `Placement { base: Vector3, rotation: Rotation }`,
  `Rotation { q: [f64; 4], raw_axis: Option<Vector3> }`. So `place`/`moved` take
  a **placement record**, not a matrix.
- `transform_geometry(&Shape, &Matrix4, copy: bool)`; `Matrix4 { m: [f64; 16] }`.
  So the baked path takes a **4×4 (16-value) matrix**, not 3×4. The guest passes
  `copy = true` (the boundary is immutable/versioned, so it never mutates the
  input), and the flag is not exposed.
- `elements(&Shape, ElementKind) -> Vec<ElementRef>` where
  `ElementRef { shape, name }`; `ElementKind` is the enum, not a string.
  Slice 1 returns the names; `resolve(&Shape, &str) -> Option<Shape>` gets a
  handle back.
- `bounds -> Option<(Vector3, Vector3)>` and `mass_properties -> Option<MassProperties>`;
  `None` is not an error.
- `is_degenerate(&edge: &Shape) -> Result<bool>` is **per-edge**, hence
  `is-edge-degenerate(edge: name)`.
- `save_shape -> Vec<u8>` is infallible (empty on failure); the contract uses a
  fallible `save-shape`.

## 3. Errors mirror `FailureKind`

- `FailureKind::Invalid { reason: InvalidReason, message }` —
  `NonPositiveValue`, `EmptySelection`, `NullShape`, `EdgeNotOnShape`,
  `UnresolvableElement`, `DegenerateProfile`, `Other`.
- `FailureKind::Kernel { operation, message }`, `UnsupportedOperation`,
  `OcctError::NotDone { operation }`.

Host-lifecycle errors (`StaleShape`, `WrongHost`, `Closed`) and wasm traps are
**not** in the WIT error; the host enforces them before/around the call.

## 4. `mesh-view` is dropped

A record of `u32` pointers into guest memory cannot work across a component
boundary: the host has no pointer into the guest (canonical ABI copies lists),
guest memory can grow/realloc between calls, and "valid until the next call" is
not expressible. The hot path is the shipped `FCMB` binary body
(`tessellate-binary`), measured at 0.4 ms vs 12.8 ms JSON on the spring.

## 5. Locked Slice 1 WIT

```wit
package ferrocad:geometry@0.1.0;

interface types {
    enum invalid-reason {
        non-positive-value,
        empty-selection,
        null-shape,
        edge-not-on-shape,
        unresolvable-element,
        degenerate-profile,
        other,
    }

    record invalid-error {
        reason: invalid-reason,
        message: string,
    }

    record kernel-error {
        operation: string,
        message: string,
    }

    /// Mirrors `FailureKind`. Host-lifecycle errors and traps stay host-side.
    variant error {
        invalid(invalid-error),
        not-done(string),
        unsupported(string),
        kernel(kernel-error),
    }

    record vec3 {
        x: f64,
        y: f64,
        z: f64,
    }

    /// Mirrors `ferrocad_types::Rotation` (quaternion + raw axis).
    record rotation {
        q: list<f64>,
        raw-axis: option<vec3>,
    }

    /// Mirrors `ferrocad_types::Placement`.
    record placement {
        base: vec3,
        rotation: rotation,
    }

    /// Mirrors `ferrocad_types::Matrix4` (16 values, row-major).
    record mat4x4 {
        m: list<f64>,
    }

    record bounds {
        min: vec3,
        max: vec3,
    }

    record mass-properties {
        volume: f64,
        area: f64,
        length: f64,
        center: vec3,
    }

    enum element-kind {
        solid,
        shell,
        face,
        wire,
        edge,
        vertex,
    }

    record tessellation-options {
        linear: option<f64>,
        angular: f64,
        relative: bool,
    }

    record capability-set {
        supported-ops: list<string>,
    }
}

interface backend {
    use types.{
        error,
        placement,
        mat4x4,
        bounds,
        mass-properties,
        element-kind,
        tessellation-options,
        capability-set,
    };

    resource shape {
        /// Element names for one kind (Slice 1: no resource fanout).
        elements: func(kind: element-kind) -> result<list<string>, error>;
        /// Resolve a positional name (Edge1) to a handle.
        resolve: func(name: string) -> result<option<shape>, error>;
        /// Per-edge degeneracy (the trait's `is_degenerate` takes an edge).
        is-edge-degenerate: func(edge: string) -> result<bool, error>;

        /// Operations return only the new shape (lineage stays host-side).
        fillet: func(edges: list<string>, radius: f64) -> result<shape, error>;
        fuse: func(other: borrow<shape>, tolerance: f64) -> result<shape, error>;

        /// Location-only placement vs. baked geometry (drops lineage).
        place: func(placement: placement) -> result<shape, error>;
        moved: func(placement: placement) -> result<shape, error>;
        transform-geometry: func(matrix: mat4x4) -> result<shape, error>;

        /// Queries: unbounded / empty shapes return none, not an error.
        bounds: func() -> result<option<bounds>, error>;
        mass-properties: func() -> result<option<mass-properties>, error>;
        shape-tolerance: func() -> result<f64, error>;

        /// Hot viewport path: shipped FCMB payload with part topology.
        tessellate-binary: func(options: tessellation-options) -> result<list<u8>, error>;

        /// Fallible native-shape serialization; the bytes are opaque to the contract.
        save-shape: func() -> result<list<u8>, error>;
    }

    capabilities: func() -> capability-set;
    make-box: func(dx: f64, dy: f64, dz: f64) -> result<shape, error>;
    load-shape: func(data: list<u8>) -> result<shape, error>;
}

world geometry-kernel {
    export types;
    export backend;
}
```

## 6. Implementation handoff

1. **This doc and the index** are the record; the WIT above parses with
   `wasm-tools component wit`.
2. **Wire Slice 1 over the existing `dispatch` arms**: `make-box`,
   `load-shape`, `save-shape`, `fillet`, `fuse`, `place`, `moved`,
   `transform-geometry`, `bounds`, `mass-properties`, `shape-tolerance`,
   `is-edge-degenerate`, `tessellate-binary` (`FCMB`), `elements`, `resolve`,
   `capabilities`. Map `FailureKind`/`InvalidReason` onto the `error` variant in
   one place.
3. **Port `EchoHost`'s lifecycle guards into the kernel host**: token,
   generation, `StaleShape`/`WrongHost`/`Closed`, trap retirement.
4. **Parity before expanding**: byte-identical `FCMB` and BRep against the raw
   backend on the same inputs, plus `FailureKind` mapping parity on invalid
   inputs (`NonPositiveValue`, `EdgeNotOnShape`, `NotDone`).

## 7. Slice 1 result (2026-12-04; host moved 2026-12-05)

Implemented in `crates/ferrocad_occt_wasm/src/geometry_wit.rs` (guest, feature
`geometry-wit`). The guest calls the typed `OcctBackend` directly, not
`dispatch`, so `FailureKind`/`InvalidReason` reach the WIT `error` variant; the
wire ABI's error frame is a bare string and cannot carry the classification.

On 2026-12-05 the parallel host
`crates/ferrocad_occt_wasm_host_wit/src/geometry.rs` (`GeometryHost`) was
deleted; the parity suite in `tests/geometry.rs` now drives
`ferrocad_geom_wasm_host::WasmGeometryHost` through `GeometryBackend` (see §9).

`tests/geometry.rs` (opt-in via `FERROCAD_GEOMETRY_WASM=1`; one raw compile and
one component compile, shared across tests) passed 3/3 on 2026-12-05:

- `geometry_parity_with_raw`: byte-identical `encode_tessellation` and BRep;
  matching bounds, mass properties, tolerance, element names, resolve presence,
  edge degeneracy, and `fillet`/`fuse`/`place`/`moved`/`transform-geometry`
  BRep output; `load-shape` round-trips.
- `failure_kind_mapping`: `EdgeNotOnShape` (unknown edge), `NonPositiveValue`
  (negative fillet radius), `EmptySelection` (no edges). `UnresolvableElement`
  and the invalid-BRep variant stay guest-internal because the trait's
  `is_degenerate` takes a resolved handle and `load_shape` is `Option`-shaped.
- `lifecycle_guards`: `WrongHost` across two hosts via
  `WasmGeometryHost::validate`; the host still serves afterwards. `StaleShape`
  after a trap is covered by the fast fixture in §9.

`tessellate-binary` returns the kernel `encode_tessellation` body (part topology
included), not the addon `stage_meshes` `FCMB` `Row` codec: stage rows are a
host display structure, not kernel geometry.

## 8. Neutrality follow-up (2026-12-05)

Three changes make the contract backend-agnostic, so a non-OCCT guest and a
generic host can implement it without depending on an OCCT crate:

- **`save-shape` / `load-shape` replace `save-brep` / `load-brep`.** The bytes
  are opaque, backend-native serialization, matching
  `GeometryBackend::save_shape` / `load_shape`; the interface no longer names
  OCCT's BRep format. For the OCCT guest the payload is still BRep, which the
  OCCT-specific host and tests say explicitly.
- **The tessellation codec moved to `ferrocad_geom`.** `encode_tessellation`,
  `decode_tessellation` and `TessellationError` now live in
  `crates/ferrocad_geom/src/tessellation_wire.rs`; `ferrocad_occt_wasm_abi`
  re-exports them (its `decode_tessellation` maps `TessellationError` onto the
  wire `WireError`), so the raw host and `Mesh` are unchanged. The codec already
  serialized the neutral `Tessellation`, so the move removes the last reason a
  guest would need an OCCT-named crate to return a mesh. The hardened reader
  (length checks before allocation, trailing-byte rejection) moved with it, and
  the two hostile-input tests moved to the codec's module.
- **The contract moved to `ferrocad_geom_wit`.** `geometry.wit` now lives in
  `crates/ferrocad_geom_wit/wit/`. The crate is dependency-free and exposes
  `WIT_DIR` for tests and tooling; because a proc macro cannot evaluate a
  `const` from another crate, the guest and host bindgen macros point at
  `../ferrocad_geom_wit/wit` instead.

Re-validated after the change: the guest rebuilds, the gate is unchanged
(wrapper 0 imports, inner `$main` 2 resource intrinsics), and the parity suite
passed 3/3 with byte-identical `encode_tessellation` and BRep (2026-12-05).

## 9. Generic host (2026-12-05)

`crates/ferrocad_geom_wasm_host` implements `GeometryBackend` over any
`ferrocad:geometry@0.1.0` component, with no OCCT and no OCCT-ABI dependency. It
wires the Slice 1 surface above; every other trait method keeps its
`UnsupportedOperation` default (`cut` is explicit, because the trait gives it no
default).

- **Capabilities are intersected, not forwarded.** `BOOLEANS`, `FILLET`,
  `CHAMFER`, `TESSELLATION` and `TOPOLOGY` all survive now that `cut`, `common`
  and `chamfer` are wired. A caller never sees a capability whose operation
  would answer `UnsupportedOperation`.
- **Drops are deferred and generation-guarded.** A `Shape` clone shares an
  `Arc<LeaseHandle>`; the last clone queues its lease without taking the store
  lock, and the host drains the queue at the next call. A lease from an earlier
  generation is skipped, so an id reused after a respawn is not released by a
  stale handle.
- **`elements` returns sub-shape views** (parent lease + name), not resolved
  resources; `is_degenerate` understands the view, and owned-resource ops reject
  it. Resource fanout is the Slice 2 replacement.

The fast fixture (`crates/ferrocad_geom_wasm_host/fixtures/geometry`, fake
shapes) runs the trait contract in ~0.02 s. The OCCT parity suite
(`ferrocad_occt_wasm_host_wit/tests/geometry.rs`) runs this host through
`GeometryBackend` against the raw ABI, sharing one compiled component across the
tests.

## 10. Slice 2: cheap queries and fanout (2026-12-05)

The contract adds, on `resource shape`:

```wit
/// Owned handles for the same enumeration `elements` names (Slice 2).
sub-shapes: func(kind: element-kind) -> result<list<shape>, error>;

shape-hash: func() -> result<u64, error>;
is-valid: func() -> bool;
element-kind: func() -> option<element-kind>;
count-sub-shapes: func(kind: string) -> result<u64, error>;
```

These map to the existing trait methods `shape_hash -> Result<u64>`,
`is_valid -> bool`, `element_kind -> Option<ElementKind>`,
`count_sub_shapes(&str) -> Result<usize>`, and the same `elements`
enumeration. `sub-shapes` is **additive**: `elements -> list<string>` stays for
the cheap-name path, and the generic host exposes the fanout as
`WasmGeometryHost::sub_shapes` (an inherent method, not a trait override)
rather than replacing `elements`' sub-shape views.

### Measurement (release, this machine; 2026-12-05)

Fast fixture, median of 30, `N` = faces. `lifecycle` = sub-shapes call + drop +
the drain at the next host call.

```text
N      elements us   sub-shapes us   drain us   lifecycle us
12           8.45            5.73        3.96          11.66
64          48.05           31.02       16.17          61.37
256        178.66          146.93       73.56         226.48
1024       467.66          528.62      383.58        1146.87
```

OCCT component, median of 20; `elements` includes the OCCT sub-shape
extraction, `delta` is the resource fanout on top of it.

```text
solid   kind    N   elements us  sub-shapes us  delta us  drain us  lifecycle us
box     Face    6         7.33           7.40      0.07      2.99         14.79
box     Edge   12        13.10          15.46      2.37      4.50         19.56
fillet  Face    7         6.34           5.48     -0.86      2.51         10.05
fillet  Edge   15        12.74          15.11      2.36      3.67         17.19
fused   Face   14        13.52           9.61     -3.91      3.37         15.56
fused   Edge   31        22.43          22.81      0.38      6.31         32.83
```

**Read:** at the measured CAD cardinalities the fanout delta is within noise
(±4 µs) and the deferred-drop burst is 2.5–6.3 µs, so `list<shape>` is safe
there. The synthetic 1024-handle case shows the scaling limit: a 0.38 ms drain
(2.3 % of a 16.67 ms frame) and 1.15 ms call+drain (6.9 %). An operation that can
return thousands of handles should stream or cap them instead of fanning out in
one call. Absolute timings are machine- and OCCT-version-specific; only same-run
comparisons transfer.

The OCCT parity suite (`slice2_queries_match_the_raw_abi`) pins `is_valid`,
`element_kind`, `count_sub_shapes`, the `elements`/`sub-shapes` counts, and a
nonzero stable `shape_hash` against the raw ABI. `shape_hash` is TShape identity,
so raw and WIT values are not compared across lanes.

## 11. Worker ownership and epoch cancellation (2026-12-05)

`WasmGeometryHost` now owns its `Store` on a dedicated `ferrocad-geom-wasm`
thread. Every `GeometryBackend` call is a job on an `mpsc` channel with a
per-call reply channel; the caller blocks for the reply. `cancel()` sets a
per-call flag and calls `Engine::increment_epoch`; the in-flight guest traps at
its next epoch check, the worker retires the store, bumps the generation and
the next call respawns.

The guards that keep cancellation from leaking:

- `in_flight` is set only for the duration of a guest call, so `cancel()` while
  the worker is idle is a no-op.
- Each call re-arms `Store::set_epoch_deadline(1)` relative to the engine's
  *current* epoch, so an increment that arrives after a call finished cannot
  kill the next one.
- A trap becomes `Error::Cancelled` only when the flag was set for that
  invocation; `finish()` clears it. The store is retired either way, and a
  pre-cancel handle is `StaleShape` afterwards.
- Dropping the host cancels a spinning call first, closes the channel and joins
  the worker (a spinning guest would otherwise hang the join).

### Handoff (release, median)

```text
ping (channel only)      6.53 us
shape-hash (+ WIT call)  7.07 us   (guest work ~0.54 us)
make-box (+ WIT call)    7.07 us   (guest work ~0.54 us)
```

The `ping` row is the per-call cost the worker adds over the in-process host
from §10.

### Fanout after the worker

Same machine, medians of 30/20; each call includes the handoff.

```text
fast fixture   N   elements us  sub-shapes us  drain us  lifecycle us
              12        17.31          14.01     14.33         32.99
              64        30.05          20.72     14.04         42.00
             256        70.15          56.52     51.34        124.32
            1024       383.18         305.19    197.18        576.27

OCCT  solid  kind    N  elements us  sub-shapes us  delta us  drain us  lifecycle us
      box    Face    6        16.72          15.13     -1.58     13.05         27.75
      box    Edge   12        20.11          20.58      0.47     12.05         32.78
      fillet Face    7        14.52          14.46     -0.06      9.41         25.80
      fillet Edge   15        21.66          22.41      0.75     12.98         43.38
      fused  Face   14        26.20          24.58     -1.62     11.52         35.97
      fused  Edge   31        82.56          85.04      2.48     16.67         58.33
```

The two fanout tables are not a row-for-row speedup comparison: the worker adds
the handoff and the per-handle work dominates at large N. At OCCT cardinalities
the `sub-shapes - elements` delta stays within ±3 µs and the lifecycle stays
under 60 µs (0.36 % of a 16.67 ms frame).

### Validation

Fast suite: 11/11 contract tests (including cancel-in-flight and
cancel-while-idle) and 3/3 echo lifecycle. OCCT parity: 4/4 through the worker.
```

## 12. `cut`, the boolean capability, and shell wiring (2026-12-05)

- **`cut` is wired.** The WIT world gains
  `cut: func(other: borrow<shape>, tolerance: f64) -> result<shape, error>`; the
  guest calls `OcctBackend::cut`, and `WasmGeometryHost` implements
  `GeometryBackend::cut`. `BOOLEANS` is now in the wired capability set, so
  `capabilities()` advertises union **and** difference; `CHAMFER` is now wired
  and advertised too. The OCCT parity suite compares raw and WIT `cut`
  BReps byte-for-byte and expects `BOOLEANS` on both capability checks.
- **The shell can select the WIT kernel.**
  `GeometryKernel::Wit` (`--geometry-backend=wit`,
  `FERROCAD_GEOMETRY_BACKEND=wit` or the `FERROCAD_KERNEL_BACKEND=wit` alias)
  makes `ferrocad_shell_rust` load `ferrocad_geometry.component.wasm` through
  `WasmGeometryHost` (feature `wit-kernel`, on by default) and install it with
  `ferrocad_part::register`. The artifact is looked for in
  `FERROCAD_GEOMETRY_COMPONENT`, `FERROCAD_KERNEL_DIR`, `target/`, and beside
  the executable; a missing artifact or a build without the feature logs one
  line and falls back to linked OCCT.
- **Document equivalence (headless `--stl`, sample `Fillet`).** Native and WIT
  both export 40 triangles / a 2084-byte binary STL, with identical bounds,
  area (583.043898988589) and volume (980.094094543525). The bytes differ only
  in last-bit vertex/normal values, which come from the wasm vs native OCCT
  build. The same-build control is the parity suite (raw core module vs WIT
  component, byte-identical BRep/tessellation for box/fillet/fuse/cut).
- The raw sandbox `--stl` lane was not used for the grade: `wasmi` interpreting
  the 20 MB module exceeded the 10-minute bound here, so the same-build control
  remains the parity suite rather than a raw document export.

## 13. Browser lane: jco → JS adapter → Web Worker (2026-12-05)

The browser half of the WIT geometry lane now runs the same component in a real
browser. The artifact comes from the already-built component via
`crates/ferrocad_web_gpui/transpile-kernel.sh`:

```sh
npx -y @bytecodealliance/jco transpile target/ferrocad_geometry.component.wasm \
  -o crates/ferrocad_web_gpui/www/kernel-wit/generated \
  --name ferrocad_geometry --bindgen-enable-wasm-exnref
```

`--bindgen-enable-wasm-exnref` is required: the OCCT core module is built with
exnref and jco refuses it otherwise. The output (~30 MB
`ferrocad_geometry.core.wasm` + 261 KiB glue + `interfaces/*.d.ts`) is
gitignored under `www/kernel-wit/generated/`: generate it, do not commit it.

`transpile-kernel.sh` also writes `ferrocad_geometry.core.wasm.br` (Brotli q9
by default: the current 75-op component is 35,614,291 → 6,403,331 B, ~6 s).
`BROTLI_QUALITY` accepts 0–11 for a smaller artifact; the release kernel uses
q11 via `tools/package-kernel.sh`. `kernel-wit-serve.py` sends it with
`Content-Encoding: br` when the client advertises `br`, so the browser decodes it
before `WebAssembly.compileStreaming` — the same transfer path a production
host/CDN uses. Without `br`, or without the `.br` file, it serves the raw module.

The browser **shell** now installs this lane by default: `index.html` imports
`wit-bridge.js` before `init()`, `ferrocad_shell_web::install_wit_kernel` attaches it
to `ferrocad_shell_rust`'s kernel slot and registers it with `ferrocad_part` before
the script half boots, and `ferrocad_shell_web::WitBridgeBackend` implements
`GeometryBackend` over the main thread. The jco calls are synchronous, so no worker
or `SharedArrayBuffer` bridge is needed (the shell already blocks the main thread for
geometry). `crates/ferrocad_web_gpui/wit-shell-check.sh` boots the real shell and
asserts the kernel line, `Box · 12 triangles`, `Fillet · 40 triangles`, and `stage
draws Fillet`. A missing `generated/` tree logs a warning and boots on
`NullBackend`. Nothing in the browser module links OCCT: the app wasm is 54 MB (was
85 MB with `TopoDS_Shape` in it) and the kernel ships once, as the WIT component.

Three hand-written files under `www/kernel-wit/`:

- `kernel.worker.js` — imports the generated module, owns every guest `Shape`,
  and exposes a flat integer-id API (never the resource objects). A module
  worker evaluates the 30 MB component at import time (top-level await), and
  Chrome drops messages posted before that evaluation completes, so the worker
  posts `{__ready}` only after its `onmessage` is installed and the adapter
  queues requests until then.
- `kernel-adapter.js` — main-thread client: a reply map, generation-scoped
  handles (`handle + generation`, so a pre-`cancel()` handle is refused rather
  than aliasing a fresh resource — the same token+generation rule the desktop
  host enforces), and `cancel()` = terminate + respawn. Terminate is the
  browser's coarse analogue of epoch interruption: in-flight calls reject with
  `Cancelled`, and the next call spawns a new worker at the next generation.
- `harness.html` / `harness.js` — the graded page.

Headless grade (`crates/ferrocad_web_gpui/kernel-wit-harness.sh`, a CDP driver so
it waits for the async worker round-trips, and `kernel-wit-serve.py` for the
Brotli transfer; Chrome 157, SwiftShader): **17/17 checks pass** on
`makeBox(10,10,10)`:

- bounds `0..10`, volume 1000, area 600, 6 faces / 12 edges;
- `tessellate-binary` → 12 triangles / 1361 B; `save-shape` → 3747 B and a
  `load-shape` round trip of the same size;
- `fillet(Edge1, 1)` → 40 triangles; `fuse`/`cut` valid; `place` (90° about Z +
  translation) → min.x −9 / max.y 12; `transform-geometry` translation valid;
- lifecycle: `cancel()` bumps 1 → 2, a pre-cancel handle is `StaleShape`, the
  respawn serves, and an in-flight call rejects with `Cancelled`.

Warm single-sample perf logged by the harness (not a benchmark): makeBox ≈1.2 ms,
tessellate ≈3.8 ms, save ≈7.7 ms.

Feature coverage is measured separately by the shared
`ferrocad_occt_conformance` suite (now **142 checks**): the WIT desktop host
measured **142 supported, 0 unsupported, 0 failed** on 2026-12-06 against the
built component. The last 13 are the live methods that previously had no WIT op:
`make_offset`, `make_thickness`, `make_faces`, `make_comp_solid`,
`make_shell_from_wires`, `add_wire_to_face`, `defeature`, `project`,
`project_shape`, `null_shape`, `limit_tolerance`, `fix_tolerance` and
`edge_center_of_curvature_at`.

Two of the fifteen newly wired methods have no shared check. `make_evolved` is
on the wire but aborts native OCCT 8.0.1: a done-but-null result is
dereferenced in `ferrocad_occt::make_evolved` for every input (an existing kernel
bug, not a doorway one). `from_iges_bytes` is compiled out of the wasm kernel
(it stages a temporary file), so the WIT doorway reports it unsupported; native
IGES import keeps its own tests.

The WIT lane also exposed and fixed a host bug: `elements()` returns sub-shape
views, and ops that took `&[Shape]` rejected them with `SubShape`. `bounds`,
`make_wire`, `make_shell`, `make_solid`, `make_filled_face`, `fillet_variable`,
`make_face_on_surface` and the new ops now resolve a sub-shape view inside the
worker job, so `Shape.Edges`-style inputs work. The `geometry` CI job re-measures
the ABI doorways against the same checks. The browser harness above is a geometry
smoke test, not that suite.

## 14. Doorway retirement (2026-12-06)

`resolve_kernel` is now **WIT → Native**. The raw `alloc`/`invoke` sandbox
(Door 2) is retired as a runtime: `--geometry-backend=wasm` still parses but
selects the WIT component with a log line, and `ferrocad_shell_rust` no longer
depends on `ferrocad_occt_wasm_host` or defines a `wasm-kernel` feature. The raw
host and its `Op` ABI remain compiled for the conformance/bench harness
(`ferrocad_occt_wasm_host*`, the `wasm-kernel` CI job), never as a product
fallback.

The product component no longer links the raw ABI at all: `ferrocad_occt_wasm`
gates `kernel_abi` and `ferrocad_occt_wasm_abi` behind the `raw-abi` feature
(default on, for the shipped raw kernel and the bench), and the `geometry-wit`
build uses `--no-default-features`. The WIT guest has its own shape arena
(`src/arena.rs`) and encodes `tessellate-binary` with
`ferrocad_geom::encode_tessellation`, the same body every doorway returns. The
component shrank from 35.8 MB to 35.1 MB raw (6.44 MB → 6.37 MB Brotli).

Proven: the component instantiates and runs in a browser worker; the exnref core
module transpiles with jco and produces the same geometry the desktop parity
suite does; the stale-handle rule holds across a worker restart.

Not proven / not attempted: an **asynchronous** worker-hosted lane — the trait is
synchronous, so a worker would need a blocking spin on the main thread with no UI
benefit, and the main-thread bridge is what ships; epoch-level cancellation parity
(the adapter's `cancel()` terminates and respawns); and browser op timing beyond the
three single-sample numbers above.
