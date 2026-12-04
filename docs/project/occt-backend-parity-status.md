# Backend parity status: the OCCT kernel doorways

Status: reference (measured 2026-12-04). Companion to
[`backend-parity-status.md`](backend-parity-status.md) (the scripting runtimes) and
[`occt-roadmap.md`](https://github.com/ferrocad/ferrocad_occt_cxx/blob/main/docs/occt-roadmap.md).

FerroCAD has **one** geometry implementation:
`ferrocad_occt::OcctBackend` is linked both into the native binary and into the
wasm guest. Native and wasm therefore differ only in the **doorway** — direct
trait calls versus the `alloc`/`invoke` transport. Geometry logic cannot drift.
What *can* drift is doorway coverage, and that is what this page measures.

The shared suite `ferrocad_occt_conformance` runs the same checks against both
doorways. The `geometry` CI job requires **all** of them on native; the `wasm`
job requires the checked-in baseline and fails on any wrong answer, while
reporting the remaining checks as the demand backlog.

## 1. The doorways at a glance

| Doorway | Host | Kernel | Transport |
| --- | --- | --- | --- |
| **Native** | desktop, in process | `OcctBackend` | direct `GeometryBackend` calls |
| **Wasm host** | desktop | the same `OcctBackend`, inside the guest | `alloc`/`dealloc`/`invoke` (§3) |
| **Wasm web** | browser worker | the same `OcctBackend`, inside the guest | the same ABI over `postMessage` |

`OcctBackend` is a `Copy` zero-sized type (`pub struct OcctBackend;`), so the
guest constructing it per `invoke` is free and carries no instance state. A
future phase that needs state (tolerances, caches) must put it in the guest
module, not on the backend value.

The system map (hosts, Layer 4, the seam, both doorways and the sandbox) is in
[`../developer/architecture.md`](../developer/architecture.md) §0.

## 2. The measurement (2026-12-04)

| Measure | Value |
| --- | --- |
| `GeometryBackend` trait methods | **155** |
| ABI `Op` variants | **25** (23 `Trait`, 2 `Internal`: `ping`, `drop_shape`) |
| guest `dispatch` arms | **23** (25 ops; `fuse`/`cut` and `place`/`relocate` share an arm) |
| host proxy methods | **24** (the 23 trait ops plus `capabilities`, which is not an op) |
| op registry | one `op_registry!` macro in `ferrocad_occt_wasm_abi` |
| wire ABI version | **2** (typed `postcard` bodies; opcodes are name hashes, not hand numbers) |
| op gate | `tools/wasm_ops.py --check` (ABI ↔ guest ↔ host ↔ baseline) |
| kernel version | guest exports `abi_version()`; host fails closed on mismatch |
| unknown opcode | `STATUS_UNSUPPORTED` → `GeomError::UnsupportedOperation` |
| app demand (distinct methods called via `backend()`) | **~45** |
| shared conformance checks | **47** |
| native doorway | **47 / 47 supported**, 0 failed |
| wasm doorway | **25 supported, 22 unsupported, 0 failed** |

The wasm "25 supported" is the 23 baseline checks plus `copy_shape` (whose
trait default clones the handle, the blessed behaviour for an immutable-handle
backend) and `center_of_mass` (whose trait default derives it from
`mass_properties`). The 22 unsupported checks are the demand backlog in §5.
`same_shape` is deliberately **not** in the suite: its trait default compares
`Shape` handle identity (`Arc::ptr_eq`), not OCCT `TShape + location`, so across
the wasm arena it would pass only by accident. It is a wire-backlog op (§5).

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

## 3. Capability matrix

| Capability | Native | Wasm host | Notes |
| --- | --- | --- | --- |
| Box primitive | ✅ | ✅ | `make_box` |
| Sphere / cylinder / cone | ✅ | — | backlog |
| Fuse / cut | ✅ | ✅ | |
| Common / general fuse | ✅ | — | backlog |
| Fillet | ✅ | ✅ | edge list by name |
| Chamfer / variable fillet | ✅ | — | backlog |
| Tessellation | ✅ | ✅ | |
| Element enumeration (`elements`) | ✅ | ✅ | |
| Element resolution (`resolve`) | ✅ | ✅ | |
| Placement / relocation | ✅ | ✅ | |
| BRep save / load | ✅ | ✅ | bytes round-trip |
| STEP read / write | ✅ | ✅ | in-memory |
| BRep text (`brep_string`) | ✅ | — | backlog |
| Bounds | ✅ | ✅ | `bounds` |
| Optimal bounds | ✅ | ✅ | `optimal_bounds` (same codec, two flags) |
| Mass properties / centre of mass | ✅ | ✅ | `mass_properties`; `center_of_mass` derives from it |
| Static moments / inertia matrix | ✅ | ✅ | `static_moments`, `inertia_matrix` |
| Principal properties | ✅ | — | backlog |
| Topology reads (`children`, `count_sub_shapes`, `outer_wire`, …) | ✅ | — | backlog |
| Surface reads (`surface_type`, `surface_data`, `curve_of`) | ✅ | — | backlog |
| Shape kind / state (`element_kind`, `is_degenerate`, `is_closed`, `shape_tolerance`, `shape_hash`) | ✅ | ✅ | |
| Shape queries (`shape_type`, `is_valid`, `is_equal`, `orientation`) | ✅ | — | backlog |
| Shape identity (`same_shape`) | ✅ | — | backlog: needs arena-id semantics, not handle `Arc` |
| Clean / refine / reversed | ✅ | — | backlog |
| Compound / vertex construction | ✅ | — | backlog |
| Extrude | ✅ | — | backlog |
| IGES read / write | ✅ | ❌ | **non-goal** (kernel carries no `TKDEIGES`) |
| HLR / reflect lines | ✅ | ❌ | **non-goal** (kernel carries no `TKHLR`) |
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

## 5. Demand-driven backlog (Strangler Fig)

The 22 checks the wasm doorway leaves on the default implementation, plus
`sub_shapes_of_type` (whose OCCT implementation accepts only `"Compound"` /
`"CompSolid"`, so the box fixture cannot assert it):

- **Measurement**: `principal_properties`.
- **Topology**: `children`, `count_sub_shapes`, `outer_wire`, `vertex_point`.
- **Surface / curve reads**: `surface_type`, `surface_data`, `curve_of`.
- **Shape queries**: `shape_type`, `is_equal`, `orientation`.
- **Edits / builders**: `clean`, `refine`, `reversed`, `common`,
  `make_compound`, `make_sphere`, `make_cylinder`, `make_cone`, `make_vertex`,
  `extrude`.
- **Persistence**: `brep_string` (the ASCII form; the binary/STEP forms are
  already on the wire).
- **Not yet asserted** (needs a richer fixture or correct semantics):
  `make_edge`, `make_wire`, `make_face`, `make_faces`, `transform`, `moved`,
  `face_value_at`, `face_uv_nodes`, `is_infinite`, `is_valid`.
- **Shape identity**: `same_shape`. The trait default is `Shape::is_same`
  (`Arc::ptr_eq` on the handle), which is **not** OCCT `TShape + location`:
  two host handles for the same arena id carry different `Arc`s, so the default
  would answer `false` where OCCT answers `true`, and `true` for a cloned copy
  where OCCT answers `false`. Implement it over the guest arena id (and
  generation) before claiming it.

Wiring any of these is the same four steps (§6); no geometry is reimplemented.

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
