# Backend parity status: the OCCT kernel doorways

Status: reference (measured 2026-12-06). Companion to
[`backend-parity-status.md`](backend-parity-status.md) (the scripting runtimes) and
[`occt-roadmap.md`](https://github.com/ferrocad/ferrocad_occt_cxx/blob/main/docs/occt-roadmap.md).

FerroCAD has **one** geometry implementation:
`ferrocad_occt::OcctBackend` is linked both into the native binary and into the
wasm guest. Native and wasm therefore differ only in the **doorway** — direct
trait calls versus the `alloc`/`invoke` transport. Geometry logic cannot drift.
What *can* drift is doorway coverage, and that is what this page measures.

The shared suite `ferrocad_occt_conformance` runs the same checks against both
doorways. The `geometry` CI job requires **all** of them on native; the `wasm`
job requires the checked-in baseline and fails on any wrong answer. Tier 1 has
no remaining demand backlog: every per-verb check passes on the wasm doorway.
Tier 2 (the end-to-end B-rep benchmark) is pinned to a measured floor on wasm;
its seven open cases are recorded in §2.2.

## 1. The doorways at a glance

There are **five** geometry doorways: native, the raw `alloc`/`invoke` wasm host, the
browser's linked-OCCT build, and the two component-model `ferrocad:geometry` doorways
(WIT desktop and WIT web). Native and the raw wasm host measure 129/129 on the shared
suite; the browser's linked build runs the same `OcctBackend` code, and the two WIT
doorways expose the 109-check subset (below). **WIT is now the default on both the
desktop and the browser**; the raw and linked kernels are the full-surface fallback.

| Doorway | Host | Kernel | Transport |
| --- | --- | --- | --- |
| **Native** | desktop, in process | `OcctBackend` | direct `GeometryBackend` calls |
| **Wasm host** | desktop | the same `OcctBackend`, inside the guest | `alloc`/`dealloc`/`invoke` (§3) |
| **Linked wasm (browser)** | browser main thread | the same `OcctBackend`, compiled into the app's wasm | direct `GeometryBackend` calls (no guest boundary) |
| **WIT desktop** | desktop | the same `OcctBackend`, inside a component | `ferrocad:geometry` WIT via `ferrocad_geom_wasm_host` (Wasmtime component) |
| **WIT web** | browser main thread | the same `OcctBackend`, inside a jco-transpiled component | `ferrocad:geometry` via jco, installed as `globalThis.__ferrocadWit` (main-thread wasm-bindgen bridge; no worker) |

The WIT desktop doorway loads a `ferrocad_geometry.component.wasm` and drives it
through `ferrocad_geom_wasm_host`; the WIT web doorway runs the same component
through jco on the main thread (`ferrocad_shell_web::install_wit_kernel`, no
worker — the component's calls are synchronous). Both the component's
`capabilities()` is masked to the WIT surface
it exposes (`BOOLEANS`, `FILLET`, `CHAMFER`, `TESSELLATION`, `TOPOLOGY`), so an op
outside that surface keeps its `UnsupportedOperation` default.
The 129/129 measurement in §2 is the three ABI doorways; the WIT doorways run the same
checks but expose a smaller surface today (§2.1).

`OcctBackend` is a `Copy` zero-sized type (`pub struct OcctBackend;`), so the
guest constructing it per `invoke` is free and carries no instance state. A
future phase that needs state (tolerances, caches) must put it in the guest
module, not on the backend value.

The system map (hosts, Layer 4, the seam, both doorways and the sandbox) is in
[`../developer/architecture.md`](../developer/architecture.md) §0.

## 2. The measurement (2026-12-06)

These counts cover the native and ABI (`alloc`/`invoke`) doorways; the two WIT component
doorways (§1) are measured separately and expose a masked subset.

| Measure | Value |
| --- | --- |
| `GeometryBackend` trait methods | **155** |
| ABI `Op` variants | **151** (149 `Trait`, 2 `Internal`: `ping`, `drop_shape`) |
| guest `dispatch` | covers all **151** ops (a pair or two share an arm, e.g. `fuse`/`cut`) |
| host proxy methods | **149** (every `Trait` op; `capabilities` is host-local, not an op) |
| op registry | one `op_registry!` macro in `ferrocad_occt_wasm_abi` |
| wire ABI version | **2** (typed `postcard` bodies; opcodes are name hashes, not hand numbers) |
| op gate | `tools/wasm_ops.py --check` (ABI ↔ guest ↔ host ↔ baseline) |
| kernel version | guest exports `abi_version()`; host fails closed on mismatch |
| unknown opcode | `STATUS_UNSUPPORTED` → `GeomError::UnsupportedOperation` |
| shared conformance checks | **129** |
| native doorway | **129 / 129 supported**, 0 failed |
| wasm doorway | **129 supported, 0 unsupported, 0 failed** |

The wasm "129 supported" is the whole suite; the checked-in baseline pins 128 of
them, and the one beyond it is the trait default `copy_shape` (clones the
handle, the blessed behaviour for an immutable-handle backend).
`center_of_mass` is now a regular op: the old default used `mass_properties`,
whose volume regime puts a planar face's centre at the origin. The wasm doorway
matches native exactly: no conformance check is left on a default that changes
an answer.

### 2.1 The WIT doorway (2026-12-05)

The component-model doorways run the same 129 checks through
`ferrocad_geom_wasm_host::WasmGeometryHost`. Over the current
`ferrocad_geometry.component.wasm` the **WIT desktop doorway reports 102
supported, 27 unsupported, 0 failed** on the last full local run (2026-12-06).
Seven further ops are now wired and pinned in `WIT_BASELINE` —
`surface_type`, `surface_data`, `make_face_on_surface`, `make_face_on_band`,
`face_curve_on_surface`, `bspline_surface_interpolate`, `bspline_edit` —
moving the wired total to an expected **109 supported / 20 unsupported**. The
`geometry` CI job re-measures the batch; it is the measurement of record.

- The 102 are the 98 wire-backed checks plus four trait defaults that derive
from wired primitives — `center_of_mass` (`mass_properties`), `same_shape`
(`shape_hash`), `is_infinite` (bounds), and `copy_shape` (handle clone).
`moved`, `capabilities`, `sub_shapes_of_type`, and `shell_free_edges` are wired
but are not suite checks (the last is gate-blocked by `make_shell`).
- The curve/surface DTO ops now cross the wire as typed records: `edge-curve`
(`line`, `line-segment`, `circle`, `arc`, `ellipse`, `elliptical-arc`,
`hyperbola`, `arc-of-hyperbola`, `parabola`, `arc-of-parabola`,
`bezier-curve`, `bspline-curve`), `surface-data`, `surface-spec`, `pcurve-data`,
`bspline-surface-data`, `nurbs-curve` and `bspline-edit`. The recursive offset
variant is deliberately absent and reports `unsupported`.
- The ~20 remaining `unsupported` entries are the parametric builders: the
`make_*` builders (wire/face/shell/solid/loft/pipe/helix/thread/ruled
surface/filled face), `extrude`, `fillet_variable`, the B-spline builders,
`make_shape_from_mesh`, `remove_internal_wires`, `reflect_lines`, and
`shell_free_edges` (gate-blocked by `make_shell`). The suite prints them by
name. `WIT_BASELINE` in
`crates/ferrocad_occt_wasm_host_wit/tests/geometry.rs` pins the wired set and
may only grow.

So the WIT doorways are close to ABI parity but not there yet: the *component*
exposes a product-shaped subset (the generator's 79 mechanical ops plus the
hand-wired curve/surface DTO ops), while the raw ABI doorways expose all 150
ops.

The WIT web doorway is the same component through jco, and the browser shell now
installs it **by default** (`ferrocad_shell_web::install_wit_kernel`).
`crates/ferrocad_web_gpui/wit-shell-check.sh` boots the real shell in headless
Chrome and asserts the kernel line, `Box · 12 triangles`, `Fillet · 40
triangles`, and `stage draws Fillet`, with the core wasm served Brotli-compressed
(35.6 MB → 6.4 MB). A missing `kernel-wit/generated/` tree logs a warning and
falls back to linked OCCT. The separate 17-check jco harness in
`www/kernel-wit/harness.html` remains a focused geometry smoke test.

Steady-state cost of the doorway (release, measured on one machine; a 10 mm box):

| Operation | Native | Wasm | Wasm / native |
| --- | ---: | ---: | ---: |
| `make_box` | ~55 µs | ~71–83 µs | 1.3–1.5× |
| `tessellate` (12 tri) | ~703 µs | ~980–1129 µs | 1.4–1.6× |
| `fillet` (1 edge) | ~1720 µs | ~2264–2405 µs | 1.3–1.4× |
| `fuse` | ~4452 µs | ~4809–5212 µs | 1.1–1.2× |
| `save_shape` (BRep) | ~315 µs | ~654–725 µs | 2.1–2.3× |

Kernel start is ~0.40 s warm (AOT cache) and tens of seconds cold. The per-op
tax is fixed marshal/copy overhead, largest on small ops and byte round-trips;
compute-heavy booleans are close to native.

### 2.2 Tier 2: the end-to-end B-rep benchmark (2026-12-06)

`ferrocad_occt_conformance::bench::run_bench` adds 18 black-box modelling
chains (booleans, fillets, shells, lofts) with four stages each: build,
analytic invariants, a downstream edit, and a STEP round-trip. The full
contract is in
[`brep-kernel-benchmark.md`](../project/tasks/brep-kernel-benchmark.md).

| Measure | Value |
| --- | --- |
| Tier-2 cases | **18** |
| Native (OCCT 8.0.1) | **18 / 18** |
| Wasm host (OCCT 8.0.2) | **11 / 18**, pinned as a floor in `tests/kernel.rs::BENCH_BASELINE` |
| Wasm passing | `B-01`…`B-06`, `F-01`, `S-02`, `N-01`, `N-03`, `N-04` |

The seven open wasm cases are not seven geometry failures:

- **All seven are the raw ABI's error channel.** F-02…F-05, S-03 and N-02 make
  the same refusal native makes, and S-01 takes the new curvature pre-check, but
  the guest sends only `STATUS_ERROR` plus a display string. The host maps that
  to `HostError::Kernel` and `OcctWasmBackend::classify` reports
  `Kernel { operation: "wasm" }`; the benchmark can no longer see that the
  operation was `fillet`, `make_thickness` or `make_loft`, so a `MayRefuse`
  case records `FAIL` instead of `Refused`. The fix belongs in the transport (a
  structured guest error carrying kind and operation), not in the benchmark.
- **N-04 is fixed.** It was never an 8.0.2 geometry difference: the host had no
  `center_of_mass` override, so the trait default used the volume regime and
  reported `(0, 0, 0)` for planar faces. `CenterOfMass` is now an ABI op and the
  full rebuild chain passes, including the captured-face name and the volume
  drift.

The wasm run reports no `Aborted` case: the rebuilt artifact refuses S-01
before OCCT and S-03 with a typed `NotDone`, rather than returning the invalid
body seen with the 2026-12-05 artifact. A `DropShape` trap can be printed when
the backend is dropped (tier 1 too); it happens after the report and is a
guest-side destruction follow-up, not a verdict.

## 3. Capability matrix

| Capability | Native | Wasm host | Notes |
| --- | --- | --- | --- |
| Box primitive | ✅ | ✅ | `make_box` |
| Sphere / cylinder / cone | ✅ | ✅ | `make_sphere`, `make_cylinder`, `make_cone` |
| Fuse / cut | ✅ | ✅ | |
| Common / general fuse | ✅ | ✅ | `common`, `general_fuse` |
| Fillet | ✅ | ✅ | edge list by name |
| Chamfer / variable fillet | ✅ | ✅ | `chamfer`, `fillet_variable` |
| Tessellation | ✅ | ✅ | |
| Element enumeration (`elements`) | ✅ | ✅ | |
| Element resolution (`resolve`) | ✅ | ✅ | |
| Placement / relocation | ✅ | ✅ | |
| BRep save / load | ✅ | ✅ | bytes round-trip |
| STEP read / write | ✅ | ✅ | in-memory |
| BRep text (`brep_string`) | ✅ | ✅ | |
| Bounds | ✅ | ✅ | `bounds` |
| Optimal bounds | ✅ | ✅ | `optimal_bounds` (same codec, two flags) |
| Mass properties / centre of mass | ✅ | ✅ | `mass_properties`; `center_of_mass` derives from it |
| Static moments / inertia matrix | ✅ | ✅ | `static_moments`, `inertia_matrix` |
| Principal properties | ✅ | ✅ | `principal_properties` |
| Topology reads (`children`, `count_sub_shapes`, `outer_wire`) | ✅ | ✅ | |
| Vertex point | ✅ | ✅ | `vertex_point` |
| Surface type (`surface_type`) | ✅ | ✅ | |
| Surface data / curve (`surface_data`, `curve_of`) | ✅ | ✅ | |
| Shape kind / state (`element_kind`, `is_degenerate`, `is_closed`, `shape_tolerance`, `shape_hash`) | ✅ | ✅ | |
| Shape type / orientation (`shape_type`, `orientation`) | ✅ | ✅ | |
| Validity (`is_valid`) | ✅ | ✅ | `is_valid` |
| Is equal (`is_equal`) | ✅ | ✅ | |
| Shape identity (`same_shape`) | ✅ | ✅ | `same_shape` over the guest arena id |
| Clean / reversed | ✅ | ✅ | |
| Refine | ✅ | ✅ | `refine` |
| Compound / vertex construction | ✅ | ✅ | `make_compound`, `make_vertex` |
| Extrude | ✅ | ✅ | `extrude` |
| IGES read / write | ✅ | ✅ write / ❌ read | export `iges_bytes` over the guest; import (`from_iges_bytes`) is native-only (OCCT has no IGES `ReadStream`) |
| HLR / reflect lines | ✅ | ✅ | `reflect_lines`; needs `ferrocad_occt_cxx` 0.4.6 (`TKHLR`) |
| Filesystem I/O | ✅ | ❌ | **non-goal** (byte verbs instead) |

## 4. What is one implementation (guaranteed parity)

- **The geometry backend**: `ferrocad_occt::OcctBackend` is the single
  implementation of `GeometryBackend`. Native calls it directly; the wasm guest
  calls the same type. There is no second geometry code path to keep in step.
- **The op registry**: `ferrocad_occt_wasm_abi::op_registry!` is the single
  source of truth for the `Op` enum, the wire name, the kind and the typed
  request/response. Each entry declares `Variant => "wire", Kind, Request =>
  Response`; the macro derives the enum, the marker type and its `KernelOp`
  impl. Opcodes are **not** hand-numbered: each is the FNV-1a hash of the wire
  name ([`op_id`]), computed at compile time as the enum discriminant, so adding
  or deleting an op never renumbers another, and two names that collide fail to
  compile (`E0081`). `tools/wasm_ops.py --check` (preflight CI) enforces
  lockstep: every op has a guest dispatch arm, every `Trait` op has one host
  method wiring the matching op, no surface names an op outside the registry,
  and every `tests/kernel.rs::BASELINE` entry is a registered `Trait` op. The
  guest `match` is exhaustive, so a new registry op fails to compile until its
  arm exists.
- **Typed bodies**: standard ops are `serde` + `postcard` over DTOs in
  `ferrocad_occt_wasm_abi` (so `ferrocad_geom` stays dependency-free). Two fast
  paths bypass `postcard`: `Tessellation` uses the hardened length-prefixed raw
  codec, and `save_shape` / `load_shape` / `step_bytes` / `from_step_bytes` pass
  raw bytes through. The `Reader` validates every list length against the
  remaining buffer before allocating and rejects trailing bytes, so a corrupt
  peer cannot OOM or over-read the host.
- **The transport**: `OcctWasmBackend::exchange::<O: KernelOp>` is the only typed
  call path: it encodes `O::Request`, sends `O::ID`, and decodes `O::Response`.
  The raw byte method is private, so neither the `GeometryBackend` methods nor
  the worker's `DropShape` teardown can hand-build bytes or parse a response by
  hand; every trait method is a thin adapter over `exchange`. Wire → neutral
  conversions (`BoundsWire` → `(Vector3, Vector3)`, `MassPropertiesWire` →
  `MassProperties`, …) live in the ABI crate, so the host has no bespoke
  decoders.
- **Versioning and unknown ops**: the guest exports `abi_version()`, and the
  host refuses a module whose version differs from `ABI_VERSION` (currently
  **2**); `tools/package-kernel.sh` derives the manifest's `abi_version` from
  the crate so the two cannot drift. An opcode the guest does not know returns
  `STATUS_UNSUPPORTED`, which the host maps to `GeomError::UnsupportedOperation`
  (not a kernel failure), so a newer host calling an older `.wasm` degrades
  cleanly and the worker survives.
- **The conformance contract**: `ferrocad_occt_conformance::run(&dyn
  GeometryBackend)` is the one suite. `ferrocad_occt_conformance/tests/native.rs`
  asserts it fully; `ferrocad_occt_wasm_host/tests/kernel.rs` asserts the
  baseline through the artifact.
- **The trap contract**: a guest trap is a `HostError::Trap`, never a process
  abort, and the host respawns on the next call (`HostError::StaleShape`
  invalidates the old arena). See the host crate docs.

## 5. Coverage notes (what the suite does not assert)

The conformance suite passes end to end on the wasm doorway (129 / 129), the same
as native; nothing is left on a trait default. Tier 2 is the exception: it is
18 / 18 on native and 11 / 18 on wasm, with the pinned floor and the seven open
cases explained in §2.2. Two methods are deliberately outside the shared suite:

- `split_shape`: wired and gate-checked, but the `(tool, face)` pairing is awkward
  to build from the shared fixture, so it has no behavioural check.
- `from_iges_bytes`: native-only (so not over the guest). OCCT's
  `IGESSelect_WorkLibrary` implements `ReadFile` but not `ReadStream`, so the
  native backend stages the bytes in a temporary file and a filesystem-less guest
  cannot import IGES; it is covered by a native unit test instead.

Adding coverage is the same four steps (§6); no geometry is reimplemented.

## 6. How parity grows (the Strangler Fig rule for kernel ops)

When a workbench needs an operation on the wasm host:

1. Implement it on `OcctBackend` (usually already there — the single
   implementation).
2. Add one `op_registry!` entry (opcode, wire name, kind, layout). The macro
   derives the enum and maps; the guest `match` then fails to compile until the
   dispatch arm is added.
3. Add one host proxy macro invocation (or a hand-written method for a
   non-standard shape); `tools/wasm_ops.py --check` fails until it wires the
   matching op.
4. Pin it in `ferrocad_occt_conformance`; CI runs the suite in both the
   `geometry` and `wasm` jobs. Raise the wasm baseline name in
   `tests/kernel.rs` at the same time.

## 7. Known kernel hazards (not parity gaps)

- **Degenerate revolve** (`BRepPrimAPI_MakeRevol` on a profile lying on its own
  axis) `SIGSEGV`s in OCCT. Native refuses it before the call
  (`InvalidReason::DegenerateProfile`). Under wasm the fault is a trap, so the
  process survives and the host respawns; the pre-check is still worth keeping
  for a clear error.
- **`BRepOffsetAPI_MakeEvolved` on a single straight edge** `SIGSEGV`s. The
  method is on both doorways; guard the spine before calling it when a workbench
  needs the sweep. Under wasm the fault is recoverable.

These are the reason the wasm doorway is the shipping default, not a parity
defect to chase.

## 8. Doorway bypass still to close

`ferrocad_part_py` calls `ferrocad_occt::{part_ops, surface_ops, shapefix,
chfi}` directly (≈48 call sites) instead of going through the trait. Those are
B-spline surface/curve editing, shape fixing and 2-D chamfer. They are native
today and must either move onto the trait (and then the wire) or be declared a
native-only Python surface. This is the largest hidden dependency on the native
kernel.
