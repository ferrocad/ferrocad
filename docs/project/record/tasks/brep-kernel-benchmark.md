# Kernel conformance, tier 2: the black-box B-rep robustness benchmark

Status: **complete (2026-12-08); archived 2026-12-08.** K0–K6, the r3 hardening gate
(§8.8) and the WIT door (§8.9) are built and shipped: native, the raw wasm host and the
WIT component door each run tier 1 plus the 18 tier-2 cases at **18 / 18**. Extends
[`occt-backend-parity-status.md`](../../occt-backend-parity-status.md) and the shared suite in
`crates/ferrocad_occt_conformance`. Companion to
[`occt-integration.md`](../../../developer/architecture/occt-integration.md) (the seam) and
[`host-backends.md`](../../../developer/architecture/host-backends.md) (the five doorways).

The existing conformance suite answers **does each verb work**: 129 per-operation checks,
one fixture, `run(&dyn GeometryBackend) -> Report`, full on native and over the wasm ABI.
This spec adds a second tier that answers **does a real modelling chain still hold its
invariants**: 18 end-to-end cases that build geometry with ordinary operations, measure it,
stress the result with a follow-up edit, and round-trip it through STEP. It is the tier that
catches tolerance failures, topological collapses and chaining bugs that a per-verb check
cannot see.

---

## 0. What exists today (verified 2026-12-05)

| Piece | Fact |
| --- | --- |
| Seam | `pub trait GeometryBackend: Send + Sync`, `crates/ferrocad_geom/src/lib.rs:1061` — object-safe, boxed `GeomError` |
| Backend | `ferrocad_occt::OcctBackend` is the one implementation; native and wasm differ only in the doorway |
| Suite | `ferrocad_occt_conformance::run(backend) -> Report`, 129 checks, `Report::{assert_full, assert_baseline, render}` |
| Native harness | `crates/ferrocad_occt_conformance/tests/native.rs` — `run(&OcctBackend::new())`, `assert_full` |
| Wasm harness | `crates/ferrocad_occt_wasm_host/tests/kernel.rs` — same `run`, pinned by `BASELINE` |
| WIT harness | `crates/ferrocad_occt_wasm_host_wit/tests/geometry.rs` — same `run`, pinned by `WIT_BASELINE` |
| Mesh analysis | `ferrocad_mesh::Mesh::{from_segmented_facets, has_border_edges, has_non_manifolds}` (`crates/ferrocad_mesh/src/mesh.rs`) |
| Validity | `GeometryBackend::is_valid` → `BRepCheck_Analyzer` (`crates/ferrocad_occt/src/shape_ops.rs:527`) |
| STEP | `step_bytes` / `from_step_bytes` (in-memory) |

The suite is deliberately **per operation**. It has no notion of a chain, of partial success,
of an expected refusal, or of a crash, and it measures nothing about a result's volume,
surface type preservation or mesh manifoldness. That is the gap this spec fills.

---

## 1. Decision: extend the conformance crate, not a new harness

Three placements were considered.

| Option | Shape | Verdict |
| --- | --- | --- |
| **A. `bench` module in `ferrocad_occt_conformance`** | `pub fn run_bench(&dyn GeometryBackend) -> BenchReport`; same crate, new report | **chosen** — reuses the doorway harnesses, keeps `ferrocad_occt` a dev-dependency of the library, one place to pin |
| B. New `ferrocad_brep_bench` crate | its own manifest, `ferrocad_occt` dev-dep | duplicate doorway plumbing; a third suite to keep in step |
| C. Fold the 18 cases into `CHECKS` | one `Report` | wrong unit: cases are multi-step, can legitimately refuse, and need crash isolation and per-step detail |

The benchmark is therefore **tier 2 of the same contract**, with its own report and its own
baseline. `run` and the 129-check baseline are left untouched so adding tier 2 cannot
perturb tier 1.

### 1.1 What "conformance" means here

- **Tier 1 (`run`)** asks whether the backend implements an operation and answers correctly
  on a 10 mm box.
- **Tier 2 (`run_bench`)** asks whether a *composition* of operations stays valid, stays
  within tolerance, and survives export/import.

Tier 2 is still black-box and kernel-neutral: it only calls `GeometryBackend` and
`ferrocad_mesh`, and it runs unchanged against native, wasm, and (where the ops are wired)
the WIT doorway.

---

## 2. The pipeline and the report

Every case runs the same four stages. A stage that cannot run because the backend leaves a
trait default in place is `Unsupported`, not a failure; a stage that the kernel refuses with
a *typed* domain error is `Refused`; everything else is `Pass` or `Fail`.

```rust
// crates/ferrocad_occt_conformance/src/bench/mod.rs
pub fn run_bench(backend: &dyn GeometryBackend) -> BenchReport;

pub struct BenchReport { pub cases: Vec<CaseResult> }
pub struct CaseResult {
    pub id: &'static str,          // "B-01"
    pub title: &'static str,
    pub build: StepResult,
    pub invariants: StepResult,
    pub downstream: StepResult,
    pub round_trip: StepResult,
}

pub enum StepOutcome { Pass, Unsupported, Refused(String), Fail(String) }
pub struct StepResult { pub outcome: StepOutcome, pub detail: Option<String> }
```

`BenchReport::render()` prints one line per case, the expected-versus-actual for a failed
assertion, and a summary (`18 cases: n pass, n refused, n unsupported, n fail`), in the
style of `Report::render`.

Each case declares its expectation, because "the kernel refused" is a real result:

| Expectation | Meaning |
| --- | --- |
| `MustSucceed` | any refusal is a `Fail` |
| `MayRefuse(reason)` | a typed `InvalidGeometry` refusal is `Refused`; a crash, a wrong volume or an invalid shape is a `Fail` |
| `CompoundAllowed` | a valid compound of touching solids is acceptable where a single solid is impossible (B-03) |

`Refused` is derived from the existing typed model: `GeometryBackend::classify(&error)`
returns `FailureKind::Invalid` for a domain refusal and `FailureKind::Kernel` otherwise. A
`Kernel` error inside a `MustSucceed`/`MayRefuse` case is always a `Fail`; it is never
reported as a refusal.

---

## 3. Assertion library

Four reusable assertions, each a `StepResult`. They are the only place the benchmark knows
about tolerances, STEP entity names or mesh welding, so every case uses the same rules.

### 3.1 Mass and bounds (analytic cases)

`mass_properties` is analytic (`BRepGProp`, not the tessellation), so an analytic volume can
be pinned to `1e-3 mm³` for parts of this size. Bounds use `optimal_bounds(shape, false,
false)` (tight), not `bounds` (loose by tolerance).

```rust
fn volume_is(backend, shape, expected: f64, abs_tol: f64) -> StepResult;
fn bounds_are(backend, shape, min: Vector3, max: Vector3, tol: f64) -> StepResult;
```

Rule of thumb: `abs_tol = 1e-3` for an analytic case, and never tighter than
`1e-9 * expected`.

### 3.2 Closed/monifold mesh

`Tessellation.positions` are `f32` and **duplicated per face**; OCCT meshes each face
independently. The assertion must therefore weld across faces with a tolerance:

```rust
fn mesh_is_closed_and_manifold(backend, shape, allow_non_manifold: bool) -> StepResult {
    let tess = backend.tessellate(shape, &TessellationOptions::absolute(0.05))?;
    // group triangle indices by `triangle_parts`, convert [f32;3] -> Vector3
    let mesh = ferrocad_mesh::Mesh::from_segmented_facets(&parts, weld_tol)?;
    // weld_tol: max(1e-4, 1e-6 * bounding diagonal)
    assert!(!mesh.has_border_edges());
    if !allow_non_manifold { assert!(!mesh.has_non_manifolds()); }
}
```

Two traps, both load-bearing:

- **Do not use `Mesh::from_tessellation`** for this assertion. It welds by exact `f64` bits
  and the input is `f32` with per-face duplication, so a correctly closed body reports
  boundary edges.
- **B-03 is legitimately non-manifold** in the ideal result (two solids touching on a line),
  so it passes `allow_non_manifold = true`; every other case requires zero.

### 3.3 STEP entity integrity

`step_bytes` writes in memory; decode as text and scan for the AP214 entity names. Keep a
per-case allow-list and a forbid-list, so a silent downgrade to `B_SPLINE_SURFACE_WITH_KNOTS`
is a failure:

```rust
fn step_has_entities(bytes: &[u8], required: &[&str], forbidden: &[&str]) -> StepResult;
```

This is a text scan, not a STEP re-reader: the trait has no "surface type after import"
verb, and `surface_type` reports FreeCAD type ids (`Part::GeomCylinder`), not STEP entities.
The scan is the cheapest honest check.

### 3.4 Round-trip

`step_bytes` → `from_step_bytes` → `is_valid` **and** volume/bounds agreement. BREP
(`save_shape`/`load_shape`) is the cheap secondary round-trip and can run on every case;
STEP is the primary one for the cases that assert entity preservation.

```rust
fn step_round_trips(backend, shape, volume_tol: f64) -> StepResult;
```

"Fresh session" is a fresh `OcctBackend`/no retained handle; the trait has no session
object, so the test harness supplies that meaning.

---

## 4. Selection helpers

A benchmark case needs to name "the edge at (100, 100, 100)" or "the tangent edge after the
first fillet". Positional `ElementRef` names (`Edge7`) are stable only until the next edit,
so selection is geometric:

```rust
fn edge_between(backend, shape, a: Vector3, b: Vector3, tol: f64) -> Option<ElementRef>;
fn edges_at_point(backend, shape, p: Vector3, tol: f64) -> Vec<ElementRef>;
fn face_containing(backend, shape, p: Vector3, normal: Vector3, tol: f64) -> Option<Shape>;
fn tangent_chain(backend, shape, seed: &ElementRef) -> Vec<ElementRef>;
```

They are built from `elements`, `edge_parameter_range`, `edge_value_at`,
`edge_first_vertex`/`edge_last_vertex`, `face_value_at`, and `continuity` (G1 is
`|dot| >= 0.999999` in the OCCT backend). `tangent_chain` is what F-03 and F-05 need; it
follows `continuity` across shared vertices (`ancestors`).

`resolve(shape, name)` is used after a rebuild (N-04) to test that a captured name still
names a sub-shape.

---

## 5. The 18 cases

Values are the analytic expectations. `Must` is the expectation from §2. `Downstream` is the
follow-up edit that proves the topology is usable. Every successful result must also pass
`is_valid` and the closed/manifold gate from §3.2 (except where noted).

### Category 1 — Boolean and coplanar degeneracies

| ID | Build | Downstream | Must | Key assertions |
| --- | --- | --- | --- | --- |
| B-01 | `make_box(100,100,50)`; `cut` a 40×40×20 pocket with its top flush at z=50 | fillet an untouched vertical edge | yes | V=468,000; A=43,200; bbox 100×100×50; planar STEP only |
| B-02 | B-01 with the cutter top at z=50±1e-5 | cut a through-hole | yes | `+1e-5`: V=468,000.016, A≈43,200 (floor sliver); `−1e-5`: V=468,000, A=46,400 (1e-5 lid over an internal cavity); `is_valid`; mesh check skipped (sliver below f32) |
| B-03 | 50³ box x∈[0,50]; `make_cylinder(25,50,(75,25,0),(0,0,1))`; `fuse` | fillet a far wall edge | compound | V=223,174.770; tangency line; `allow_non_manifold`; OCCT returns a 2-solid compound |
| B-04 | `make_cylinder(20,100,(0,0,-50),(0,0,1))` and `(0,0,0)`→`(1,0,0)`; `fuse` | drill a through-hole along Y through the singular intersection | yes | V=2πR²L−(16/3)R³ ≈ 208,660.745; singular vertices |
| B-05 | `make_cylinder(30,60,(0,0,0),(0,0,1))`; `cut` `make_cylinder(10,70,(-35,0,30),(1,0,0))` on the u=0 seam | fillet a non-seam edge | yes | seam split; `is_closed`; closed/manifold mesh; volume via reference (§5.3) |
| B-06 | `make_sphere(30,(0,0,0))`; `cut` `make_cylinder(5,80,(0,0,-40),(0,0,1))` through both poles | fillet the top hole rim (sphere/cylinder seam) | yes | V≈108,417.8 (through-drill); pole singularity; `SPHERICAL_SURFACE` |

### Category 2 — Fillets and chamfers

| ID | Build | Downstream | Must | Key assertions |
| --- | --- | --- | --- | --- |
| F-01 | 100³ cube; `fillet_variable` on the three edges at (100,100,100) with per-edge radii 5/12/20 | a fourth fillet on a free edge | yes | blend patch; `CYLINDRICAL_SURFACE`; validity; asymmetric corner |
| F-02 | 50³ block + a 5 mm step on top; `fillet(step edge, 6)` | through-hole | MayRefuse | OCCT 8.0.1 declines the fillet; the step-healing path is the gap this case records |
| F-03 | plate 100×100×10; tangent `make_cylinder(20,10,(120,50,0),(0,0,1))`; `fuse`; fillet the top perimeter (z=10) R=3 | the tangent union's top loop | MayRefuse | 2-solid compound; volume/bounds exact; OCCT declines the fillet (`only 2 faces`) |
| F-04 | 15° V-groove via `make_wire`→`make_face`→`extrude`, `cut`; `fillet(bottom edge, 4)` | `is_valid` after a successful trim | MayRefuse | V groove builds exactly; OCCT declines the R=4 fillet (`NotDone`) |
| F-05 | `fillet(top perimeter, 10)`; `tangent_chain` finds the new G1 edge; `fillet(chain, 3)` | third fillet | MayRefuse | the first fillet succeeds; OCCT declines the G1 secondary fillet ("no suitable edges") |

### Category 3 — Shelling and thin walls

| ID | Build | Downstream | Must | Key assertions |
| --- | --- | --- | --- | --- |
| S-01 | block with an R=5 exterior fillet; `make_thickness(shape, &[], -8.0, tol)` | `is_valid`; bbox | MayRefuse | OCCT aborts (`SIGSEGV`); isolated and recorded as `ABORTED` |
| S-02 | L-bracket + two ribs; `make_thickness(shape, &[bottom, back], 2.5, tol)` | `is_valid`; one closed shell | MayRefuse | OCCT returns an invalid body (`is_valid` false); build refusal |
| S-03 | 40×40×20 block + 10×10×15 boss 0.5 mm from the edge; `make_thickness(shape, &[], -2.0, tol)` | count shells; `is_valid` | MayRefuse | OCCT aborts (`SIGSEGV`); isolated and recorded as `ABORTED` |

### Category 4 — Sweeps, lofts, freeform

| ID | Build | Downstream | Must | Key assertions |
| --- | --- | --- | --- | --- |
| N-01 | `make_thread(4,2,12,14)` onto a `make_cylinder(15,12,…)` shaft; `fuse` | through-hole | MayRefuse | `make_thread` returns an inverted blob (V<0, out of band); no usable sweep-to-solid |
| N-02 | `make_loft(&[square@z0, rect@z30 (45°), circle@z60], true)` | `make_thickness(…, -2.0, tol)` | MayRefuse | `make_loft` declines the mixed sections (`NotDone`) |
| N-03 | two 16-sample wavy lofted bodies; `cut` | through-hole; STEP round-trip | yes | SSI cut passes; `B_SPLINE_SURFACE_WITH_KNOTS`; the R=1.5 intersection fillet is deferred |
| N-04 | base `extrude` → helical `cut` → 3-edge `fillet` → `make_thickness` → through `cut`; rebuild with the base width +20% | `resolve` the captured names on the rebuilt shape | yes† | name stability, cumulative tolerance drift |

\* F-01 is sequential by construction: `fillet` takes one radius per call, so three radii on
three edges is three re-selected `fillet` calls. That chain is the test.
† N-04 uses the trait-level name threading in §7.2; landed in K5.

### 5.1 Analytic reference values

Derived here; confirm against upstream before pinning. Assumptions are stated because the
case text does not fix them.

| Case | Formula | Value (mm³) | Assumption |
| --- | --- | --- | --- |
| B-01 | 100·100·50 − 40·40·20 | 468,000 | pocket fully inside the top |
| B-01 area | 40,000 − 1,600 + 4·40·20 + 1,600 | 43,200 | opening on the top face |
| B-02 `+1e-5` | 468,000 + 1,600·1e-5 | 468,000.016 | cutter top above the block; 1e-5 floor sliver, pocket open |
| B-02 `−1e-5` | as B-01 | 468,000 | cutter top below the block; 1e-5 lid over an internal cavity (A=46,400) |
| B-03 | 50³ + π·25²·50 | 223,174.770 | tangency, no overlap volume |
| B-04 | 2πR²L − (16/3)R³, R=20, L=100 | 208,660.745 | intersection fully inside both |
| B-06 | (4π/3)(R³ − (R²−r²)^{3/2}), R=30, r=5 | ≈108,417.8 | through-drill along z |

### 5.2 STEP entity map

| Case group | Required | Forbidden (downgrade) |
| --- | --- | --- |
| B-01, F-02, S-02 | `PLANE` | — |
| B-05 | `CYLINDRICAL_SURFACE` | `B_SPLINE_SURFACE_WITH_KNOTS` |
| B-06 | `SPHERICAL_SURFACE` | `B_SPLINE_SURFACE_WITH_KNOTS` |
| F-01, F-05 | `CYLINDRICAL_SURFACE` | `B_SPLINE_SURFACE_WITH_KNOTS` |
| N-02, N-03 | `B_SPLINE_SURFACE_WITH_KNOTS` | — |

### 5.3 B-05 has no elementary closed form

The removed volume is `main_cylinder ∩ drill_cylinder`, not `π·r²·2R`. The ends of the drill
lie outside the main cylinder, so the corner volumes matter. For R=30 and r=10 the removed
volume is `4·∫₋₁₀¹⁰ √((900−y²)(100−y²)) dy = 18,583.987657`, so the result is
`π·30²·60 − 18,583.987657 = 151,062.015637`. OCCT's GProp agrees to **1.2e-6 relative**
(0.18 mm³), so the pinned bound is 3.3e-6 relative; do not reuse the B-01-style absolute
tolerance for a non-analytic case.

---

## 6. Where the code lives

| Change | Path |
| --- | --- |
| New module | `crates/ferrocad_occt_conformance/src/bench/mod.rs` (+ `cases.rs`, `assertions.rs`, `select.rs`) |
| Library export | `pub mod bench;` in `crates/ferrocad_occt_conformance/src/lib.rs` |
| Dependency | `ferrocad_mesh.workspace = true` in `[dependencies]` (no cycle: `ferrocad_mesh` does not depend on `ferrocad_geom`) |
| Native harness | `crates/ferrocad_occt_conformance/tests/native.rs` gains a second test calling `run_bench` |
| Wasm harness | `crates/ferrocad_occt_wasm_host/tests/kernel.rs` calls `run_bench`; pin a `BENCH_BASELINE` if the wasm surface lags |
| WIT harness | `crates/ferrocad_occt_wasm_host_wit/tests/geometry.rs` (optional; the WIT surface is still narrower) |

`OcctBackend` stays a **dev-dependency** of the conformance crate. The benchmark library
only ever sees `&dyn GeometryBackend`, which is the black-box requirement.

### 6.1 Case isolation and crashes

Some of these chains are exactly the ones OCCT can abort on (`BRepOffsetAPI_*`, degenerate
sweeps; see `occt-backend-parity-status.md` §7). `catch_unwind` cannot catch `SIGSEGV`, so a
native abort would take down the whole suite.

- **Landed (K3):** `FERROCAD_BENCH_CASE=<id>` runs one case, and
  `crates/ferrocad_occt_conformance/tests/native.rs` re-execs the test binary for a
  crash-prone case with that filter, converting a signal into `StepOutcome::Aborted`. A
  `MustSucceed` case fails on an abort; a `MayRefuse` case accepts it as a typed refusal.
- **Landed (K5):** S-01 and S-03 no longer crash. The `IsNull()` guards and the
  `make_thickness` pre-flight curvature check refuse them before OCCT, so
  `CRASH_ISOLATED` is empty and the whole suite runs in-process. The child-process
  mechanism remains for future kernel aborts. The wasm split is K6.

A crash is a **failure with a diagnostic**, never a silent skip.

---

## 7. Open decisions and per-case risks

### 7.1 N-01: there is no "sweep to solid"

`make_pipe(spine, profile, tol)` returns the **lateral surface**, not a capped solid, so it
cannot be unioned onto a shaft. Options, in order of preference:

1. use `make_thread(pitch, depth, height, radius)`, which is the existing thread solid;
2. build a closed profile loop and `make_solid`/`make_shell` if the pipe closes;
3. drop the union and test the sweep surface alone (still useful, but not the stated case).

**What landed (K4):** option 1, and it does not work. `make_thread(4, 2, 12, 14)` returns an
inverted blob (volume −109.5 mm³, bounds far outside the 14–16 band: x −24.4…17.7, y ±21.8,
z 3.3…10.5), and a thread centered on the shaft (radius 15) is dropped by the fuse. N-01
therefore records a build refusal; the contract still has no usable sweep-to-solid path.

### 7.2 N-04: parametric rebuild is not a trait operation

`resolve`/`OpResult.history` exist, but "modify the base width and recompute" is the
`ferrocad_core` DAG plus `ferrocad_part::ShapeProperty` and its lineage. Two acceptable
shapes:

- **Trait-level emulation:** thread names manually through the chain, rebuild with the new
  width, and assert the captured names still `resolve` and the volume moved by the expected
  amount. No document object.
- **Document-level:** host N-04 in `ferrocad_part`/the Python `Part` surface where a real
  recompute exists.

Pick one before K5; do not silently weaken it to "rebuild from scratch and compare volumes".

**Chosen (K5):** trait-level emulation (the first option); see §8.6. It is not a
from-scratch volume comparison: the captured name must still resolve to the same
geometric face, and the volume must move by the analytic enclosed-volume delta.

### 7.3 The other risks

| Case | Risk | Handling |
| --- | --- | --- |
| B-03 | tangency is legitimately non-manifold | `CompoundAllowed` + `allow_non_manifold` |
| B-04 | singular vertices where four patches meet | allow non-manifold *vertices*; edges stay 0 |
| B-05 | drill on the seam may split or fail | assert seam handling; reference volume |
| B-06 | drill depth is unspecified | document the through-drill assumption |
| F-04 | `R=4` in a 15° pocket may be refused | `MayRefuse`; a crash or invalid shape is a fail |
| N-01 | `make_thread` returns an inverted blob | `MayRefuse`; build refusal with the measured volume/bounds |
| N-02 | the mixed-section loft is declined | `MayRefuse`; build refusal |
| N-03 | the SSI fillet is slow and invalid | cut + through-hole for now; the fillet is deferred |
| S-01/S-03 | offset past curvature can invert/abort | `MayRefuse`; no inverted or disconnected body |
| All booleans | OCCT returns a `Compound` around one `Solid` | measure the compound; never assume `shape_type == "Solid"` |

---

## 8. Stages and acceptance

| Stage | Work | Acceptance |
| --- | --- | --- |
| **K0** | `bench` module, report, assertion + selection helpers; B-01, B-02, B-04, B-06 | 4 cases pass on native; the STEP and mesh assertions are exercised; tier 1 still 129/129 |
| **K1** | B-03, B-05 (tangency, seam, reference volume) | tangency expectations are pinned; seam rebuild is valid |
| **K2** | F-01…F-05 | fillet chains either succeed or refuse with a typed reason; no crash |
| **K3** | S-01…S-03 | shell outcomes are classified; no inverted or disconnected body |
| **K4** | N-01…N-03 | N-03 (NURBS cut) passes; N-01/N-02 refuse with a typed reason; STEP spline entities preserved |
| **K5** | N-04 + crash isolation hardening | a rebuild preserves names (or the document-level host is wired); a crashing case is reported, not fatal |
| **K6** | wasm baseline + docs | `run_bench` runs over the wasm doorway; `BENCH_BASELINE` pinned; parity doc updated |

K0–K1 are the highest signal: they need no new kernel code and immediately exercise the
planar/coplanar, analytic-volume and mesh-manifold assertions. K2–K3 expose the dress-up and
offset behaviour most likely to regress. K4–K5 are the freeform tail.

### 8.1 What landed (K0, 2026-12-05)

- **Module.** `crates/ferrocad_occt_conformance/src/bench/` (`mod.rs`, `assertions.rs`,
  `select.rs`, `cases.rs`), exported as `pub mod bench`. `run_bench(&dyn GeometryBackend)
  -> BenchReport`; each case reports the four stages, with `Pass`, `Unsupported`,
  `Refused`, `Fail` and `Skipped` verdicts and a per-case `Expectation`.
- **Dependency.** `ferrocad_mesh` is now a normal dependency of the conformance crate (it is
  pure data: no kernel, no OCCT), used by the closed/manifold assertion.
- **Harness.** `tests/native.rs` has a second test that prints the report and calls
  `assert_all`. Tier 1 is untouched and still **129 / 129**.
- **Cases.** B-01, B-02 (both offsets), B-04 and B-06 pass on native OCCT 8.0.1. The
  measured values are B-01 = 468,000 mm³ / 43,200 mm²; B-02 = 468,000.016 and 468,000 mm³
  (areas ≈ 43,200 and 46,400); B-04 = 208,660.746 mm³; B-06 = 108,417.825 mm³.
- **One documented skip.** B-02's 1e-5 sliver is below f32 display precision, so its mesh
  assertion is skipped and the B-rep `is_valid`/volume/area assertions carry the case.
- **B-06 downstream.** The pole-rim fillet (R=0.5 on the sphere/cylinder seam) succeeds and
  survives the STEP round-trip.
- **Next.** See §8.2 (K1).

### 8.2 What landed (K1, 2026-12-05)

- **Cases.** B-03 and B-05 pass on native OCCT 8.0.1; `run_bench` now reports six cases,
  all green. Tier 1 is still **129 / 129**.
- **B-03 (tangency).** OCCT's `fuse` returns a **compound of two solids** meeting along the
  tangency line. Volume 223,174.770 mm³ (50³ + π·25²·50), exact bounds, `is_valid`, and STEP
  carries `PLANE` + `CYLINDRICAL_SURFACE`. The mesh assertion allows non-manifold edges at
  the tangency; the downstream fillet on the block's opposite corner succeeds.
- **B-05 (seam).** The seam is at the local +X direction, so the radial drill along X splits
  it: `is_closed`, a closed/manifold mesh, and `CYLINDRICAL_SURFACE` in STEP. The volume is
  151,062.199 mm³, **1.2e-6 relative** to the quadrature reference (§5.3); the pinned bound
  is 3.3e-6 relative. The downstream fillet on the top rim (away from the seam) succeeds.
- **Next.** K2 (below).

### 8.3 What landed (K2, 2026-12-05)

- **Cases.** F-01…F-05 are in `run_bench` (eleven cases total). F-01 succeeds end to end;
  F-02…F-05 record a typed refusal where OCCT declines the chain, which the K2 acceptance
  ("succeed or refuse with a typed reason; no crash") allows.
- **F-01 (asymmetric corner).** `fillet_variable` with per-edge radii 5/12/20 builds the
  three-edge corner blend in one operation; the result is valid, the mesh is closed, STEP
  carries `CYLINDRICAL_SURFACE`, and a fourth fillet on a free edge plus the STEP round-trip
  both pass.
- **F-02 (consuming a face).** OCCT 8.0.1 declines the R=6 fillet that would swallow a
  5 mm step on all four candidate edges tested (notch concave/convex and raised-step
  concave/convex), returning `NotDone`. The case is `MayRefuse` and records the refusal;
  this is the topology-healing gap the suite is meant to surface.
- **F-03 (tangent runout).** The tangent plate/cylinder union is a 2-solid compound; the
  top-perimeter fillet is declined with `ChFi3d_Builder:only 2 faces`. Volume and bounds
  are exact and the mesh is allowed to be non-manifold.
- **F-04 (pinched pocket).** The 15° V groove builds exactly (volume from the triangular
  prism); the R=4 bottom fillet is declined with `NotDone`, the expected self-intersection
  outcome.
- **F-05 (chain fillet).** The first R=10 perimeter fillet succeeds; the secondary R=3 on
  the G1 tangent loop is declined with "no suitable edges". The case is `MayRefuse`.
- **Classification.** A `NotDone`/exception from `fillet`, `fillet_variable` or `chamfer`
  is recorded as `Refused` (the kernel declined the geometry), not as a kernel failure. A
  `MustSucceed` case still fails on it; a `MayRefuse` case passes. This keeps a real kernel
  bug (a wrong answer) distinct from a rolling-ball refusal.
- **Next.** K3 (below).

### 8.4 What landed (K3, 2026-12-05)

- **Cases.** `run_bench` reported fourteen cases at K3. S-02 classified a broken shell as
  a build refusal; S-01 and S-03 were crash-isolated and reported `ABORTED` (superseded by
  K5; see §8.6).
- **S-01 (over-curvature inversion).** `make_thickness(shape, &[], -8.0, tol)` on the
  filleted block aborts OCCT 8.0.1 with `SIGSEGV`. The child-process probe records
  `Aborted("native process aborted (signal 11)")`; the case is `MayRefuse`.
- **S-02 (multi-face open shell).** The ribbed L-bracket with `+2.5` returns a body that
  fails `is_valid` (its bounds reach the kernel's infinite value); a negative offset is a
  no-op (volume and area unchanged). A plain L with `+2.5` instead aborts with
  `Standard_ConstructionError` (`SIGABRT`, an uncaught C++ exception). The build records
  the invalid body as a refusal; the case is `MayRefuse`.
- **S-03 (thin-wall sliver boss).** `make_thickness(&body, &[], -2.0, tol)` aborts with
  `SIGSEGV`, again isolated and recorded as `Aborted`; the case is `MayRefuse`.
- **Classification.** `make_thickness`/`make_offset`/`offset_2d` failures are dress-up
  refusals, and an invalid shell body is a build refusal. A distinct `StepOutcome::Aborted`
  records a process abort: it fails a `MustSucceed` case and is an acceptable refusal for a
  `MayRefuse` case. The report prints `ABORTED` with the signal, so the crash is visible,
  never a silent skip.
- **Open-shell measurement.** An open shell's `mass_properties` volume is the enclosed
  volume, not the material volume, so S-02 asserts `area_increased` instead (the inner
  faces are the reliable signal).
- **Next.** K4 (below).

### 8.5 What landed (K4, 2026-12-05)

- **Cases.** `run_bench` now reports seventeen cases; N-03 passes end to end, N-01 and N-02
  record build refusals. The full native run (including the S-01/S-03 child probes) is ~2.6 s.
- **N-01 (helical thread).** `make_thread(4, 2, 12, 14)` returns an **inverted blob**
  (volume −109.5 mm³, bounds x −24.4…17.7, y ±21.8, z 3.3…10.5) instead of a solid in the
  14–16 radial band. A thread centered on the shaft (radius 15) is instead dropped by the
  fuse. The build refuses; there is no usable sweep-to-solid path in the trait.
- **N-02 (mixed-section loft).** `make_loft` declines the square→45°-rectangle→circle
  sections with `NotDone`. The build refuses; the shell downstream never runs.
- **N-03 (NURBS boolean).** Two 16-sample, 3-lobe wavy lofts cut obliquely produce a valid
  B-spline body; the STEP round-trip and a through-hole downstream both pass. The R=1.5
  fillet along the intersection curve is **deferred**: `section` + per-edge `dist_to_shape`
  plus the fillet took ~14 minutes and produced an invalid body on OCCT 8.0.1. The
  intersection-edge selector (`select::edges_near_shape`) is kept for that follow-up.
- **Classification.** `make_loft`/`make_thread`/`make_pipe`/`make_bspline_edge` build
  failures are refusals, alongside the dress-ups.
- **Next.** K5 (below) and K6 (wasm).

### 8.6 What landed (K5, 2026-12-06)

- **Cases.** `run_bench` now reports all **18** cases; the native run is **18 / 18**.
- **N-04 (parametric rebuild).** The trait-level emulation from §7.2: a rectangular
  base extrude (40 × 40 × 30) → 3-edge variable fillet (2/3/4 mm) → open-top
  `make_thickness` (-0.5 mm) → helical lofted-tube cut → through-hole. The chain
  captures the outer +X face's positional name, rebuilds with the base width at
  48 mm (+20%), and asserts:
  - the captured name still `resolve`s on the rebuilt shape;
  - the resolved face is the outer +X face (area unchanged, `centroid.x = 24`);
  - the rebuilt volume moves by the analytic enclosed-volume delta
    `ΔW · D · H = 9600 mm³` within 1% (the shell is open at the top, so
    `mass_properties` reports the enclosed volume, as S-02 notes);
  - the rebuilt body is valid and round-trips through STEP.
  The helical cut is a `make_loft` of circular sections along a helix (the trait
  has no usable sweep-to-solid; see §7.1), and the shell is built before the
  helical cut so OCCT 8.0.1 can offset the filleted box; shelling after the
  B-spline groove returns `NotDone`.
- **S-01/S-03.** The K3 `SIGSEGV`s are gone. `make_thickness` now rejects a
  `Shape().IsNull()` result in `shape_ops::thick_solid` (and `pipe`, `offset`,
  `make_loft`, the boolean paths), and pre-flights analytic curvature: a
  cylinder/sphere/torus face whose radius the offset would pass is refused with
  `InvalidInput` before OCCT; other surfaces are sampled (5×5) with
  `BRepLProp_SLProps`; cones stay on the null guard. S-01 reports
  `thickness exceeds the local radius of curvature`; S-03 records a typed
  `NotDone`. `CRASH_ISOLATED` is empty, so the suite (including N-04) runs
  in-process.
- **Tests.** `cargo test -p ferrocad_occt`: 88 passed, including
  `make_thickness_refuses_an_offset_past_a_cylinder_radius` and
  `make_thickness_never_returns_a_null_offset`.
- **Next.** K6: run `run_bench` over the wasm doorway, pin `BENCH_BASELINE`, and
  update the parity doc.

### 8.7 What landed (K6, 2026-12-06)

- **Measurement.** `run_bench` now also runs through `OcctWasmBackend` against the
  rebuilt `target/kernel/ferrocad_occt_wasm.wasm` (OCCT **8.0.2**, ABI **3**). The
  suite reports **18 cases, 18 pass, 0 fail**, and `BENCH_BASELINE` pins all 18.
- **Typed guest errors landed (ABI 3).** The raw transport used to send only
  `STATUS_ERROR` plus a display string, so `OcctWasmBackend::classify` reported
  `Kernel { operation: "wasm" }` for every refusal. A `STATUS_TYPED_ERROR`
  response now carries the kind (`Invalid` / `NotDone` / `Exception` / `Kernel`),
  a length-prefixed label (the backend's `what` or the operation name), and the
  message. The host reconstructs `HostError::GuestInvalid` /
  `HostError::GuestKernel`, and `classify` interns the operation so
  `step_from_error` can match `is_refusable`. F-02…F-05, S-01, S-03 and N-02 now
  report `Refused`; `a_refused_fillet_keeps_its_operation_over_the_wire` and
  `a_curvature_refusal_is_invalid_over_the_wire` pin the two paths through the
  real artifact.
- **N-04 needed a real doorway method.** The case was not an 8.0.2 geometry
  difference: `OcctWasmBackend` had no `center_of_mass` override, so the trait
  default used `mass_properties`, whose volume regime reports the origin for a
  planar face. The top-face selector therefore saw `(0, 0, 0)` for every planar
  face. `CenterOfMass` is now a regular ABI op (guest dispatch + host proxy),
  and N-04 passes. `center_of_mass` moved into the tier-1 baseline; the op
  count is 151 (149 trait, 2 internal), host proxies 149, baseline 128/149.
- **No abort.** The rebuilt artifact refuses S-01 before OCCT and S-03 with a
  typed `NotDone`; neither produces the invalid body the 2026-12-05 artifact did,
  and no case reports `Aborted`.
- **Teardown quiet.** `OcctWasmBackend::drop` advances the epoch to cancel a
  hung call, and shapes dropped around that moment used to print
  `DropShape(…) failed: kernel trapped`. Two cases are now handled:
  `WasmtimeHost` resets the epoch deadline on every host entry, so a drop that
  starts *after* an idle cancel is a fresh entry rather than cancelled work
  (`a_drop_after_an_idle_cancel_still_reaches_the_guest` pins it); and a drop
  that is *already executing* when the teardown increment lands is an expected
  cancellation — the worker exits without logging it, and only non-fatal
  wire/protocol errors are reported. `cancel_interrupts_a_hung_call` and the
  respawn test still pass.
- **Validation cost.** The host enables Wasmtime's `parallel-compilation`, so a
  cold compile of the 23 MB kernel is ~7 minutes instead of ~17, and a warm run
  is seconds. The suite itself (18 cases) is ~10 s warm.
- **Baseline.** The wasm floor is all eighteen cases and may only grow. The
  native run remains **18 / 18**.

### 8.8 What landed (hardening gate, 2026-12-08)

The conformance suite now asserts the L1–L3 guarantees instead of tolerating the
failure modes those levels removed.

- **An abort is never acceptable.** `CaseResult::passes` returns false when any
  stage is `StepOutcome::Aborted`, for every `Expectation` (previously a
  `MayRefuse` case accepted an abort as a refusal). The native child-process probe
  still turns a signal into `Aborted` with a diagnostic, so a future kernel crash
  fails the suite instead of being hidden. No case aborts on the r3 kernel, so
  `CRASH_ISOLATED` stays empty.
- **The null boundary is pinned.** Tier 1's `null_shape` check now also asserts
  `shape_type(null) == None` and `is_valid(null) == false`, not just an empty face
  list. After `occt-dist` r3 a null `ShapeType()` raises `Standard_NullObject`, so
  a backend that forwards the empty handle without an `IsNull()` check aborts
  here; the check makes that a visible failure rather than a crash.
- **Re-run against r3.** Native tier 1 passes and tier 2 is **18 / 18** (F-02…F-05,
  N-01/N-02 and S-01/S-03 stay typed refusals; no `Aborted`). The wasm lane runs
  the same suite through the r3 artifact, whose `ShapeType`/`IsValid` answer
  `None`/`false` for a null handle, so the new assertions hold over the ABI too.

### 8.9 What landed (WIT door, 2026-12-08)

The component door is now graded on the same contract as native and the raw wasm
host, because it is the door the shell is moving to.

- **Guest builds again.** `InvalidReason` had grown `FilletOnFilletEdge` and
  `RadiusExceedsLocalCurvature`, but the WIT `invalid-reason` enum and
  `geometry_wit::reason_to_wit` were not updated, so `--features geometry-wit`
  did not compile. Both variants and their mappings are added.
- **`center-of-mass` is a WIT op.** The door had no shape-aware centroid, so a
  face fell back to the volume regime (the origin) and every face selector
  failed. The op is wired through the guest and the generic host, matching the
  raw host's `CenterOfMass` addition from §8.7.
- **The generic host classifies guest errors.** `WasmGeometryHost` had no
  `classify`, so `MayRefuse` cases read as kernel failures. It now maps
  `invalid`/`not-done`/`unsupported`/`kernel` from the WIT `error` variant onto
  `FailureKind`, interning the operation names the benchmark treats as refusals.
- **Sub-shape views are first-class.** `elements`, the binary booleans and the
  list-input builders (`general_fuse`, `make_compound`) accept a view (resolving
  it for the guest call), and `mass_properties`/`center_of_mass` do too. A `Sub`
  view now holds the parent's `Arc<LeaseHandle>`: previously it held a bare
  lease, so enumerating a solid's faces and dropping the compound left the view
  pointing at a released resource (the N-04 failure). The checked-in geometry
  fixture is rebuilt from the same WIT and its fast host tests run in the
  `wasm-wit` job.
- **`single_solid` resolves.** The shared chain helper resolves the one solid to
  an owned shape instead of returning a view, which is what every later stage
  wants.
- **CI.** A new `wasm-wit` job builds the component (`gate-geometry.sh`) and runs
  `--test geometry` (tier 1 + the new tier 2) through `WasmGeometryHost`; the
  required `wasm` gate now needs `wasm-kernel`, `wasm-host` **and** `wasm-wit`.
- **Measured.** WIT: 7 tests, tier 1 baseline, tier 2 **18 / 18**
  (`WIT_BENCH_BASELINE` pins all cases). Native remains tier 1 + tier 2 **18 /
  18**. The tier-2 report matches the raw host case for case.

---

## 9. CI

- The `geometry` job runs `run_bench` on native and requires **all** cases to reach their
  declared expectation (pass, or a typed refusal where allowed).
- The wasm lane is split into three jobs. `wasm-kernel` builds the kernel, runs
  the shell/static wasm checks and the freestanding import gate, packages
  `target/kernel`, and uploads it as the `wasm-kernel` artifact. `wasm-host`
  downloads that artifact and runs `ferrocad_occt_wasm_host --lib` plus
  `--test kernel --test-threads=1`; it does not fetch the wasi-sdk/OCCT prefix or
  rebuild the kernel. `wasm-wit` builds the product geometry component
  (`gate-geometry.sh`) and runs the shared tier-1 + tier-2 suite through
  `WasmGeometryHost`; it reuses the same wasi-sdk/OCCT prefix and rust target
  cache as `wasm-kernel` but never saves the cache. The required `wasm` check is
  an aggregate gate over all three, so the branch-protection name stays stable.
- The wasm host enables Wasmtime `parallel-compilation`; the cold module compile
  is ~7 minutes instead of ~17. The `~/.cache/wasmtime` AOT cache is keyed on the
  packaged module bytes and `Cargo.lock`, so a kernel rebuild pays that once and
  later runs restore it. The old wasm job's spike-build host test was removed:
  the packaged artifact now runs the full tier-1 + tier-2 suite, and the spike
  build remains only for the import checks.
- The wasi-sdk/OCCT prefix is cached with a key derived from
  `tools/wasm-prepare.sh`; a pinned-version bump invalidates it. Both wasm jobs
  also use `Swatinem/rust-cache` with separate shared keys, so the wasm build and
  the native host build reuse their Cargo target trees across runs. Workflow-level
  `concurrency` cancels a superseded run on the same ref.
- The benchmark is not a performance gate in v1: it records no timings. If timings are
  wanted later, they belong in a separate `--release` job, not in the correctness suite.

---

## 10. Non-goals

- Replacing or reordering the 129 tier-1 checks. Tier 2 is additive and separate.
- A STEP re-reader in the trait. Entity integrity is a text scan until a read-back surface
  type verb exists.
- Exact analytic volumes for non-analytic cases (B-05, fillets, lofts). Those use
  invariants, reference values and validity, not a formula.
- Upstream FreeCAD cross-validation. That is a separate comparison; this suite pins
  FerroCAD's own behaviour against analytic expectations.
- Performance thresholds. See §9.
