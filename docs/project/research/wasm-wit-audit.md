# Wasm/WIT boundary: audit decision record

Status: decision record, 2026-12-04. The audit was worked conversationally; this page
keeps the findings that have to survive into a design doc, with the code that supports
them. The two executed spikes are
[`spikes/wit-addon`](../../../spikes/wit-addon/README.md) (component model) and
[`spikes/binary-stage-meshes`](../../../spikes/binary-stage-meshes/README.md)
(binary `stage_meshes`).

## Verdict

- There are **two** wasm boundaries, and only one is product surface. The OCCT kernel
  boundary is CI/conformance only: both hosts register the **native** `OcctBackend`
  (`crates/ferrocad_part_py/src/lib.rs:74-75`,
  `crates/ferrocad_shell_rust/src/lib.rs:85-89`), and no app crate depends on
  `ferrocad_occt_wasm_host`.
- The **addon** boundary (`ferrocad.call` + `ferrocad_*` exports) is the real third-party
  contract.
- **WIT is not indicated at the kernel boundary in this checkout.** It is plausibly
  indicated at the addon boundary as a feature-flagged pilot. The binary
  `stage_meshes` codec landed on desktop and in the browser, independently of WIT;
  its browser decode passed the two-condition rule on 2026-12-04
  (`spikes/binary-stage-meshes/README.md`).
- The governing constraint is a **build-system conflict, not an interface one**; see
  *Risks*. That is why the recommendation is a pilot order rather than an adoption.

**Scope.** This audit sees **this checkout only**. The product registers the native
backend here; if a deployment ever installs `OcctWasmBackend` as the document backend (a
flag, an edition, a web build), the frequency/payload conclusions still hold but the
"CI-only" status does not. Re-check that premise before relying on the verdict.

**Status: no WIT is in the shipped product.** The addon WIT pilot's **first slice
is landed** — `crates/ferrocad_addon_component` (guest) and
`crates/ferrocad_addon_component_host` (feature-gated `wasmtime::component` host,
lifecycle tests) — but it is not in `default-members`, is not wired to the shell,
and the shipped bundles (`ferrocad_addon_toy`/`_spring`) stay on the raw core-wasm
`ferrocad.call` contract hosted by `wasmi`. The gate change and the binary
`stage_meshes` codec are Wasm-boundary work that landed *before* (and
independently of) the WIT decision.

## 1. The two boundaries

| | OCCT kernel | Addon bundle |
| --- | --- | --- |
| Guest | `crates/ferrocad_occt_wasm` (`cdylib`, C++ OCCT linked in) | `crates/ferrocad_addon_toy`, `_spring` over `ferrocad_addon` |
| Toolchain | `wasm32-unknown-unknown`, raw core module | `wasm32-unknown-unknown`, raw core module |
| Host | `ferrocad_occt_wasm_host`, **wasmtime 51** | `ferrocad_shell_wasm`, **wasmi 2.0.4**; browser `loader.js` |
| Calls | `invoke(op_id, req_ptr, req_len) -> u64` | named exports; `ferrocad.call` import |
| Wire | postcard DTOs; `tessellate` and BRep/STEP raw | UTF-8 JSON, plus the binary display body |

Kernel entry points are `alloc`, `dealloc`, `abi_version`, `invoke` and `occt_init`
(`crates/ferrocad_occt_wasm/src/kernel_abi.rs:64-109`; the CI gate requires all four plus
`occt_init`, `.github/workflows/ci.yml:514-528`). Every kernel method is one entry in the
op registry, `crates/ferrocad_occt_wasm_abi/src/lib.rs:191-280` (44 ops at the time of
writing): a `u32` opcode that hashes the wire name plus a typed request/response.

Addon exports are `ferrocad_alloc`, `ferrocad_dealloc`, `ferrocad_commands`,
`ferrocad_run`, `ferrocad_stage_meshes`, and the optional `ferrocad_stage_meshes_bin`
(`crates/ferrocad_addon_toy/src/abi.rs:7-73`). The one import is
`ferrocad.call(ptr, len) -> i64` (`crates/ferrocad_addon/src/lib.rs:33-42`).

## 2. Call granularity

- **The pointer-move/drag hot path is kernel-free.** A move is a `Placement` write that
  carries the cached tessellation to the new handle
  (`TessellationCache::record_rigid`, `crates/ferrocad_geom/src/lib.rs:684`) and a GPU
  transform; it does not call `tessellate`. All but one kernel op are therefore
  per-edit/per-command, not per-frame.
- `tessellate` is the exception: it is the only op that is both per-sync and multi-MB.
  It is `TessellateRequest => Mesh`, where `Mesh` uses the hardened raw codec, not
  postcard (`crates/ferrocad_occt_wasm_abi/src/lib.rs:197, 626-640`).
- `save_shape`, `load_shape`, `step_bytes`, `from_step_bytes` also carry large byte
  bodies, but they are per-file-load/export rather than per-edit
  (`RawBytes`, `.../lib.rs:591-605`).
- Addon `stage_meshes` is per display sync; `commands`, `run` and the tool hooks are
  per command/gesture. The bundle caches its mesh against the five values it read
  (`mods/Spring/README.md`), which is why a sync is cheap after the first.

## 3. Memory and marshalling

- Kernel: the host writes a postcard request into [alloc] memory and calls `invoke`; the
  guest allocates the response and returns `pack(ptr, len)`
  (`crates/ferrocad_occt_wasm_abi/src/lib.rs:643-650`).
- Addon: the same packed-string contract, with the document API as an import. The
  bundle owns the response buffer and frees it (`document_api`,
  `crates/ferrocad_addon/src/lib.rs:101-111`).
- Corrected copy count on the display path: **five full kernel-boundary copies**, plus a
  display-cache clone, two display derivations, and the GPU upload. `bytemuck::cast_slice`
  is a view, `set_mesh` moves, and `Arc::ptr_eq` reuses a cache hit, so those are not
  copies. The five kernel-boundary copies are the ones a component ABI would add to.

## 4. Handles and lifetime

- A kernel shape is an arena id: `ShapeId { id: u32 }`
  (`crates/ferrocad_occt_wasm_abi/src/lib.rs:287-291`), leased with the worker
  generation: `WasmShape::new(id, commands, generation)`
  (`crates/ferrocad_occt_wasm_host/src/lib.rs:278-285`).
- `shape_id` rejects a handle whose generation is not the backend's current one
  (`.../src/lib.rs:287-295`). A fatal trap retires the worker and increments the
  generation, so every outstanding shape becomes `HostError::StaleShape`
  (`retire`, `.../src/lib.rs:255-277`). Epoch interruption is how a hang is aborted
  (`cancel`, `.../src/lib.rs:191-198`).
- **This was a latent correctness bug (fixed 2026-12-04).** The generation started at
  `1` in every `OcctWasmBackend`, so two backends accepted each other's `Shape`: B's
  `shape_id` saw generation `1` and returned A's `id` before the worker ever saw it.
  The fix is a per-backend token compared **before** the generation in `shape_id`.
  `OcctWasmBackend` now carries an `Arc<()>` token that every leased `WasmShape` shares
  (`crates/ferrocad_occt_wasm_host/src/lib.rs`); the regression is
  `a_shape_from_another_backend_is_refused`, run on the fast `echo` module so it does
  not pay the real kernel's Cranelift compile. The addon pilot validates the same
  model with a process-unique host token (`ComponentAddonHost`'s `ShapeId`), so the
  cross-host case is `WrongHost` even at generation 1.
- A WIT `resource shape` makes the ownership collision unrepresentable across backends;
  it does **not** supply the rehydration logic, which is still hand-written. That is a
  positive argument for the resource shape, not a reason to defer it.

## 5. Crash and recovery

- Kernel: wasmtime epoch interruption plus a generation counter; a trap or host panic
  retires the worker and the next call spawns a fresh instance
  (`.../src/lib.rs:7-25`). Outstanding handles are invalidated, not migrated.
- Addon: wasmi fuel only. `FUEL = 50_000_000` per entry call and `MESH_FUEL =
  200_000_000` for a display hook (`crates/ferrocad_shell_wasm/src/lib.rs:87-96`); there
  is **no generation and no respawn** — `WasmAddonHost` holds one `Instance`.
- The display mesh is rebuilt from the document; it is never persisted as the source of
  truth (see *Dual representation*). The spring re-sweeps from its four parameters.

## 6. Dual representation (must survive into any design doc)

- **The Part display mesh is a derived cache of the B-rep.** It is produced by
  `GeometryBackend::tessellate` and memoised in `TessellationCache`; a rigid move carries
  it rather than re-tessellating (`crates/ferrocad_geom/src/lib.rs:616-622, 684`).
- **The Mesh workbench is an independent source of truth.** `Mesh::Feature` owns a
  `Mesh` property and a `Placement` and mirrors one into the other
  (`crates/ferrocad_mesh/src/lib.rs:4-18`;
  `crates/ferrocad_core/src/object_registry.rs:143-149`). A migration that treats every
  mesh as a derived cache would silently break mesh-native objects.
- Transforms are applied as a placement/instance transform on the cached mesh, not by
  re-invoking the kernel. `record_rigid` exists precisely to avoid re-emitting vertices.

## 7. Toolchain constraints

- The kernel is a freestanding `wasm32-unknown-unknown` core module with no
  host-facing imports; `tools/wasm_imports.py` enforces that at the format level, and
  CI checks the documented exports (`.github/workflows/ci.yml:503-528`).
- The C++ side is linked through `wasm32-wasip1`/`exnref`; the module is then fed to a
  core-module browser loader (`www/addons/loader.js:1-17`, `WebAssembly.instantiate`).
- `ferrocad_occt_wasm_host`'s manifest says it outright: *"No Component Model until WIT
  plugins are scheduled"* (`crates/ferrocad_occt_wasm_host/Cargo.toml:21-30`).
- Component adoption is therefore a build-system project before it is an interface
  project. The `wit-addon` spike showed the export-only core module stays free of
  host-facing imports; a resource-bearing world imports only component-internal
  `[export]…/[resource-new]*` and `[resource-drop]*` at `$main`, and the component
  wrapper is import-free. The gate now checks that shape with
  `--allow-component-internal` and `--component-scope`.
- **Publish boundary (structural).** `ferrocad_shell_api` and `ferrocad_shell_wasm` are
  published; `ferrocad_addon` is `publish = false`. So any shared wire type must live in
  a published leaf — here `ferrocad_protocol` — and any code that needs the guest
  allocator must stay in `ferrocad_addon`. That is why the binary `stage_meshes` codec is
  in `ferrocad_protocol` while `respond_bytes` remains in `ferrocad_addon`. The next
  shared addon type will hit the same wall; do not put it in `ferrocad_addon` and import
  it from a published crate.

## 8. Verdict framework

Frequency classes: **command** (per edit), **load** (per document/file), **sync**
(per display sync), **internal**.

| Boundary function | Frequency | Payload | Verdict |
| --- | --- | --- | --- |
| create/transform/boolean ops (`make_*`, `fuse`, `cut`, `common`, `place`, `relocate`, `extrude`, `fillet`, `refine`, `clean`, `reversed`) | command | primitives + `ShapeId` | **WIT-suitable** (`resource shape`) |
| queries (`mass_properties`, `bounds`, `static_moments`, `inertia_matrix`, `optimal_bounds`, `element_kind`, `is_degenerate`, `is_closed`, `shape_tolerance`, `shape_hash`, `shape_type`, `orientation`, `surface_type`, `vertex_point`) | command | primitives / small records | **WIT-suitable** |
| enumerate (`elements`, `children`, `outer_wire`, `count_sub_shapes`, `resolve`) | command | `ShapeId` / `Vec<ElementWire>` | **WIT-suitable, with a resource-fanout caveat** |
| `tessellate` | sync/load | multi-MB raw mesh | **keep-raw** |
| `save_shape`/`load_shape`/`step_bytes`/`from_step_bytes` | load | large raw bytes | **WIT-suitable** (a per-load copy is acceptable) |
| `ping`, `drop_shape` | internal | primitives | **remove** (version handshake; `resource` drop) |
| addon `commands`, `run`, `stage_meshes(_bin)`, `tool`, `tool_event`, `on_event` | command/sync | JSON / binary | **WIT-suitable** (pilot) |
| addon `ferrocad.call` | command | JSON string | **WIT-suitable** (typed envelope, JSON verb payload) |

WIT sketches:

```wit
// Kernel: the handle becomes a resource, which also closes the cross-backend collision.
package ferrocad:kernel@0.1.0;
world kernel { export api; }
interface api {
  resource shape {}
  make-box: func(length: f64, width: f64, height: f64) -> result<shape, error>;
  fuse: func(a: borrow<shape>, b: borrow<shape>) -> result<shape, error>;
  elements: func(shape: borrow<shape>, kind: string) -> result<list<element>, error>;
  // tessellate stays a core-wasm raw call; do not type the mesh here.
}
```

```wit
// Addon: type the envelope; leave the dynamic verb payload as a string.
package ferrocad:addon@0.1.0;
world addon { import document; export api; }
interface document { call: func(request: string) -> result<string, error>; }
interface api {
  commands: func() -> list<command>;
  run: func(id: string) -> bool;
  stage-meshes: func(have: list<string>) -> list<mesh>;
}
```

- **For each `keep-raw`:** `tessellate` is disqualified by payload, not frequency: a
  canonical-ABI `list<mesh>` would copy a 10–20 MB body and fight the
  `record_rigid` + GPU-cache-by-`(mesh_id, generation)` path. A coarser batched WIT call
  does not help; the body is the problem, and the existing raw codec is the answer.
- **Resource-fanout caveat:** `elements` and `resolve` return many handles; with WIT each
  becomes a resource the host must drop individually. It is still suitable, but the
  lifecycle cost is real and the current `(name, u32)` pairs do not pay it. **This caveat
  survives the 44-op correction**: the registry is larger than the original 25-op count,
  so the same fanout cost is spread over *more* enumeration surfaces (`elements`,
  `children`, `outer_wire`, `resolve`), not fewer. Do not drop it when quoting the
  "frequency-suitable" framing.

### Top risks, ranked

1. **The build-system conflict gates everything.** The zero-host-import gate
   (`tools/wasm_imports.py`), the `wasm32-unknown-unknown` pin plus the
   `wasm32-wasip1`/`exnref` C++ link, and the core-module browser loader are a
   format-level conflict with componentization, not a tooling inconvenience. It is
   closed for the kernel's export-only core module by the gate change; it is open but
   scoped for the addon's versioned `ferrocad:addon-pilot/document@0.1.0.call` import.
2. **Copy amplification on `tessellate`.** Five full kernel-boundary copies; a component
   ABI would add to them. Keep the mesh raw.
3. **Missing recovery in the addon host.** There is no generation or respawn, so a
   trapped bundle leaves the page/host with a dead instance; a WIT resource model closes
   the ownership gap but not the rehydration gap. The cross-backend handle collision was
   the same class of latent bug; the kernel side is fixed (per-backend token, 2026-12-04),
   and the pilot host models it as `WrongHost`.

### Recommendation

Introduce WIT **only** at the addon boundary, behind a feature flag, as a pilot. Do not
introduce it at the kernel now. Preserve two raw escape hatches deliberately:
`tessellate`, and the binary `stage_meshes` body. Order:

1. Gate change (landed): no host-facing imports on `$main`, no component-scope imports.
2. Binary `stage_meshes` codec (landed desktop and browser; browser decode graded
   2026-12-04), with the JSON path retained.
3. Addon WIT pilot — **first slice landed** (guest + feature-gated host + lifecycle
   tests); not wired to the shell. It fixes a real gap (no lifecycle) rather than
   replacing a working mechanism.
4. Kernel `resource shape` pilot — it fixes a latent bug but replaces working code.

## 9. Addon pilot: first slice (landed 2026-12-04)

- `crates/ferrocad_addon_component` — a WIT guest (`wit/addon.wit`) with
  `document.call`, `commands`, `run`, and a `resource shape` lifecycle surface.
  **`stage_meshes` is deliberately absent**; the binary body stays raw. The guest
  and host are both opt-in behind `component-model`; target pinned to
  `wasm32-unknown-unknown` and componentized with `wasm-tools component new`.
- `crates/ferrocad_addon_component_host` — a new, `publish = false`,
  `wasmtime::component` host behind `--features component-model`. The shipped
  `ferrocad_shell_wasm` stays `wasmi`-only; neither pilot crate is in
  `default-members`.
- **Lifecycle is the deliverable.** A trap retires the store and its resources,
  increments the generation, and the next call respawns. A `ShapeId` carries a
  process-unique host token and the generation, so a stale handle (`StaleShape`)
  and a handle from another host (`WrongHost`) are rejected before the store.
  The token also models the cross-backend fix the kernel host needs.
- Gate story verified: the inner `$main` module has 3 imports
  (`[resource-new]`/`[resource-drop]` plus
  `ferrocad:addon-component/document@0.1.0.call`) and passes
  `wasm_imports.py --check --allow-component-internal --allow-import …`; the
  wrapper has 1 component-scope import, so `--component-scope` (a kernel check)
  fails as expected; the fixup module's synthetic imports are not the `$main`
  module.

The kernel token port from this design **landed 2026-12-04**
(`OcctWasmBackend`'s per-backend `Arc<()>`, `shape_id` checks it first, regression
`a_shape_from_another_backend_is_refused`); it was independent of the pilot's shell
wiring.

Remaining: wire the pilot host into the shell behind a flag, grade it against the
shipped addon path, wire the browser component path into the shell (jco is chosen
and lands as a standalone worker harness — see
[`wit-geometry-contract.md`](wit-geometry-contract.md) §13), and implement
per-handle resource release. The pilot retains each `ResourceAny` until the
instance retires; that instance-lifetime retention is deliberate and is **not** the
kernel/shipped-addon drop model.

The strongest single piece of evidence is
`crates/ferrocad_occt_wasm_host/Cargo.toml:21-30`: the kernel host is built with
wasmtime 51 **without** the Component Model, and the comment says why. WIT at the kernel
is a build decision first.

## 10. Kernel WIT bench: measured per-op delta (2026-12-04)

`crates/ferrocad_occt_wasm_host_wit` (`publish = false`, `component-model`
opt-in, not a default member) answers the audit's open question — *is WIT fast
enough at the kernel?* — with a measurement instead of a bound. See that crate's
README for the full recipe.

Two artifacts come from one crate: the no-feature raw module
(`alloc`/`invoke`) and the componentized bench world
(`ferrocad:occt-bench@0.1.0`). Both run the same OCCT build and the same
in-guest wire codec (`dispatch`); the delta is the transport
(`alloc` + linear-memory copy vs canonical-ABI lifting/lowering). The raw column
is an in-process core-module host; the shipped `OcctWasmBackend`'s worker thread
is excluded on purpose.

Same geometry is **asserted before timing**: raw and WIT are byte-identical,
and all three lanes produced 12 triangles and a 2545-byte BRep on the per-op
box. The control is `tessellate` — a component cannot reach the inner core
module's raw exports, so it is in the world, and cross-column agreement on an
OCCT-dominated op is what proves the two instances ran the same OCCT work. This
is a bench world, not the product boundary; the real mesh payload stays on the
raw boundary.

Measured median µs/op (n = 20, per-op on fixed inputs, this machine):

| op | native | raw | WIT | raw−native | WIT−raw |
| --- | ---: | ---: | ---: | ---: | ---: |
| make_box | 52.96 | 56.27 | 59.31 | +3.31 | +3.04 |
| fillet (1 edge) | 1336.32 | 1943.91 | 1964.11 | +607.59 | +20.20 |
| fuse | 8503.36 | 13834.23 | 13665.27 | +5330.88 | −168.96 |
| tessellate (12 tri) | 686.15 | 909.30 | 874.27 | +223.15 | −35.03 |
| save_shape (2545 B) | 229.33 | 376.72 | 370.95 | +147.40 | −5.78 |

Each op uses a fixed input: a 10 mm box for `make_box`/`tessellate`/`save_shape`,
one edge of it for `fillet`, a 10 mm ∪ 5 mm box for `fuse`. All three lanes
produced the same geometry (12 triangles, 2545-byte BRep); raw and WIT are
asserted byte-identical before timing. The native lane is this checkout's native
OCCT (8.0.1) against the wasm prefix (8.0.2), so `raw − native` is version- and
machine-specific; `WIT − raw` is the controlled interface delta.

Reading: `WIT − raw` is within ±4 % — noise on the OCCT-dominated ops. The
`raw − native` column is the wasm/OCCT cost, not WIT. An earlier chained variant
(one shape through the whole sequence) gave a 70-triangle / 14 316-byte mesh and
the same conclusion (+1.8 % to +5.3 %, `tessellate` −1.7 %).

Gate: raw module 0 imports; inner `$main` 2 component-internal resource
intrinsics; component wrapper 0 component-scope imports (the kernel world is
export-only, so `wasm-tools component new` needs no WASI adapter); `stage-meshes`
absent.

Not proven: that the product installs this boundary (the §8 re-scope stands),
the worker-thread cost of a production WIT host, shell wiring for the browser
lane (it now runs as a standalone worker harness — see
[`wit-geometry-contract.md`](wit-geometry-contract.md) §13 — not inside the GPUI
shell), and the full op registry (this is a controlled five-op set).

Because the guest `resource shape` releases its arena slot on drop — and the
host calls `ResourceAny::resource_drop` per op — the bench also demonstrates the
real drop model the addon pilot deferred for its instance-lifetime retention.

The fast lifecycle fixture (`fixtures/echo`, a 23 KB component with the same
resource shape and no geometry) and its `EchoHost` moved to the generic
`ferrocad_geom_wasm_host` crate when that host landed, so trap → retire →
respawn, `StaleShape`, and `WrongHost` are tested in under a second
(`tests/lifecycle.rs`, 3/3) instead of behind two 30 MB Cranelift compiles. That
host is the transferable form of the lifecycle the production WIT kernel host
would need; it is tested independently of whether the boundary ships. The
generic host is recorded in
[`wit-geometry-contract.md`](wit-geometry-contract.md) §9.

## 11. Build environment: the temp `CARGO_HOME` workaround is retired (2026-12-04)

The wasm builds used a temporary `CARGO_HOME` (`/tmp/cargo-home`) to keep the
global `[env]` CC wrapper (`CC_KNOWN_WRAPPER_CUSTOM` / `HOST_CC` / `HOST_CXX`)
out of the C++ bridge. It also dropped `rustc-wrapper = "kache"`, which silently
disabled the Rust build cache — the workaround cost more than it bought.

It is unnecessary. With kache 1.2.2 and cc 1.12.0, `cc-rs` only *recognises* a
wrapper already present in the compiler command (it does not prepend one), and
the `wasm32` target uses `CC_wasm32_unknown_unknown` / `CXX_wasm32_unknown_unknown`
(the wasi `clang++`), not `HOST_CXX`. Verified: `ferrocad_occt_cxx` for
`wasm32` and `crates/ferrocad_web_gpui/run.sh --build-only` both build with the
normal `CARGO_HOME`, and the geometry component builds and gates the same way.
The build scripts now use the normal home, so `rustc-wrapper = "kache"` caches
again; the AGENTS note was corrected to match.

(Observational, not WIT-specific: recorded here because the thread hit it.)
