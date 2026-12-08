# Operation failure: a typed, recoverable failure model for Part features

Status: **complete (2026-12-08); archived 2026-12-08.** Every stage F1–F6 is built and
shipped. Tracks [ferrocad/ferrocad#2](https://github.com/ferrocad/ferrocad/issues/2)
(closed); **F6** (the degenerate-revolve abort) was the sub-issue
[#40](https://github.com/ferrocad/ferrocad/issues/40) (closed). Companion to
[`topology-selection.md`](../../../developer/interaction/topology-selection.md) (the F0 seam)
and [`visual-language.md`](../../../developer/interaction/visual-language.md) §5 (the state
model) and §7 (one token source). `F1` landed 2026-11-01; `F2`, `F3` and `F4`
landed 2026-12-07; `F5` and `F6` landed 2026-12-08. `F6`
(filed 2026-12-01) was the first item here that was a crash rather than a misleading
message; its checked bindings shipped in `ferrocad_occt_cxx` 0.5.0 (§5.11). See §8 for
the close-out and the reopen triggers.

The premise is the project's standing bar: **with good UX the user should not have to be
careful.** A fillet that fails today is reported as a sentence in the action toast, if at
all. This task turns that sentence into a value the model can act on, so the UI can
steer the user to a valid action instead of asking them to parse prose.

---

## 0. What the tree does today (verified 2026-11-01)

The failure information is erased three times on its way to the user:

| Layer | Type | Where |
| --- | --- | --- |
| kernel | `OcctError { WrongBackend, NotDone { operation }, Exception { operation, message }, InvalidInput { what } }` | `crates/ferrocad_occt/src/error.rs` |
| seam | `GeomError = Box<dyn Error + Send + Sync + 'static>` | `crates/ferrocad_geom/src/lib.rs` |
| workbench | `String` | `crates/ferrocad_part/src/dress_up.rs` (`map_err(|e| e.to_string())`) |
| document | `invalid: bool` + `error: Option<String>` | `crates/ferrocad_core/src/document/mod.rs` |

Facts that constrain the design:

- **`ferrocad_part` cannot name `OcctError`.** Its only kernel dependency is
  `ferrocad_geom`, and the trait is object-safe, so `GeomError` is deliberately boxed.
  Any typed model has to cross that seam as data, not be downcast in the workbench.
- **`ferrocad_core` does not depend on `ferrocad_geom`** (and `ferrocad_geom` depends on
  `ferrocad_curves`, `ferrocad_lineage`, `ferrocad_types`). `DocumentObject` is where a
  failure must live, so the type cannot simply be declared in `ferrocad_geom` and stored
  in core without deciding where it belongs (§3).
- **The message already exists.** `Document::mark_invalid_with` stores it and
  `PyDocumentObject::getStatusString` renders `Invalid: <reason>`. Only the *class* of
  failure is missing, not the text.
- **`dress_up::store` keeps the last good shape** as of 2026-11-01 and records the
  reason; `containers::store` does the same since F5 (2026-12-08), so a failed
  boolean or compound no longer blanks the output (§4).

So the current state is: the user is told *that* it failed and (for fillets, chamfers and
a few patterns) *why*, in words. Nothing in the model knows whether the user asked for
something impossible — which is recoverable — or the kernel is buggy — which is
reportable and must never be presented as the user's fault.

---

## 1. The two failure classes

| | `InvalidGeometry` | `Kernel` |
| --- | --- | --- |
| means | the user asked for something invalid | a bug in FerroCAD or OCCT |
| recoverable | yes, by steering to a valid input | not by the user |
| glyph | `!` in `SUBTRACT_COLOR` | same glyph |
| affordance | a typed, clickable recovery | a "report" action carrying the record |
| must **not** offer | "report" | "fix your input" |

FreeCAD conflates these: a kernel refusal and a bad radius both surface as a shape that
disappears. They are different products. A domain error presented as a bug teaches users
to distrust the tool; a kernel bug presented as user error hides real regressions.

---

## 2. The types

```rust
pub enum OperationFailure {
    /// Domain error: the user asked for something invalid. Recoverable.
    InvalidGeometry { reason: InvalidReason, recover: Recovery },
    /// Kernel anomaly: a bug in the application or OCCT. Reportable.
    Kernel(StandardFailureRecord),
}

pub enum InvalidReason {
    FilletOnFilletEdge,
    RadiusExceedsLocalCurvature,
    SelfIntersectingResult,
    EmptySelection,
    NonPositiveValue,      // radius / distance <= 0 or non-finite
    EdgeNotOnShape,
    // ...
}

pub enum Recovery {
    /// Steer the user to the existing feature that owns the offending edge.
    AdjustExistingFillet { fillet: FilletRef },
    /// Fix implicitly by clamping the field to the largest value that works.
    ReduceRadius { max: f64 },
    /// No safe automatic repair: hold the session and explain.
    RollBackOnly,
}
```

`FilletRef` is deliberately not `ObjectId` (§3.3): the recovery is produced by a layer
that may not know the document's id type.

`StandardFailureRecord` is a plain-data snapshot, not `OcctError`:

```rust
pub struct StandardFailureRecord {
    pub operation: &'static str,   // "fillet", "chamfer", "cut", ...
    pub message: String,           // OCCT's own text
    pub kernel: &'static str,      // "OCCT 7.8.1"
    // plus whatever the report path needs (input fingerprint, doc name)
}
```

It must be constructible by any kernel, so it carries no OCCT types. The OCCT backend
fills `message` from `Standard_Failure::GetMessageString()` (7.x) / `what()` (8.x).

---

## 3. Where the types live

### 3.1 The seam is the classification boundary

`GeometryBackend` returns one boxed error. Three ways to get a class out of it:

| Option | Shape | Cost | Verdict |
| --- | --- | --- | --- |
| **A. Typed `GeomError`** | `GeomError` becomes a struct/enum carrying `FailureKind` | every `.into()` in every backend and test changes; `UnsupportedOperation` and `Box<dyn Error>` users must migrate | invasive, but the most honest type |
| **B. Classify on the trait** | `fn classify(&self, error: &GeomError) -> FailureKind`, defaulting to `Kernel` | additive: no existing signature changes, a kernel that cannot classify falls back to the *reportable* default | **recommended first step** |
| **C. Downcast in the workbench** | `(error as &dyn Error).downcast_ref::<OcctError>()` | impossible: `ferrocad_part` cannot depend on a specific backend | rejected |

Option B is also the kernel-swap-friendly shape: `OcctError::InvalidInput` →
`FailureKind::Invalid`, `Exception`/`NotDone` → `FailureKind::Kernel`, and a future kernel
writes its own two-line mapping. The default (`Kernel`) is safe because it never blames
the user.

### 3.2 The failure vocabulary is plain data, shared by the seam and the document

`InvalidReason` names fillet/chamfer facts, and the trait already owns `fillet`,
`chamfer`, `cut`, … so the failure vocabulary belongs to the same vocabulary the
trait speaks. `OperationFailure` and `Recovery` also reference a document object,
which the seam does not know about. Both sides are therefore only interested in
plain values, and the type belongs in the leaf crate both already depend on:
`ferrocad_types`. `ferrocad_geom` re-exports it for the trait and its backends.

F2 first chose the other branch of this decision (declare the types beside the
seam and let `ferrocad_core` depend on `ferrocad_geom`); §5.8 records the reversal.

### 3.3 The recovery's object reference

`Recovery::AdjustExistingFillet` has to name the feature that already owns the edge. The
producer (a backend), the holder (core) and the consumer (UI) are three layers. Two
shapes work:

- a plain `u64` id plus a documented "document object id" meaning, or
- a name (`String`) that the UI resolves through `Document::get_by_name`.

A name survives serialization and needs no id plumbing; an id survives a rename. Pick one
in §6 before implementing `F3`.

---

## 4. Where the failure surfaces

1. **`DocumentObject`** gains the typed failure. Keep `invalid` and `error` as the
   FreeCAD-compatible projection (`getStatusString`), derived from it, so nothing in the
   Python surface changes on day one.
2. **`mark_failed(id, OperationFailure)`** joins `mark_invalid` / `mark_invalid_with`.
   The workbench calls it; `mark_invalid_with` stays for callers that only have prose.
3. **Stale geometry is the failsafe.** A failed rebuild keeps the last good shape
   (done for `dress_up`, and for `containers::store` since F5). The document already
   treats a persisted `Shape` as a cache: `from_saved` marks registered objects
   `must_execute`, so the failure is re-derived at open and the cached body stays
   visible instead of blanking at load.
4. **Session state.** The visual-language §5 `SESSION_HOLD` gains a payload:
   `SESSION_HOLD(failure: OperationFailure)`. The status-bar segment, the radial-menu arc
   and the 3-D edge badge all read that one value (the §7 single-source rule).

### 4.1 UI contract

- `InvalidGeometry` → `!` triangle in `SUBTRACT_COLOR`; the detail disclosure shows
  `reason` and the **typed** recovery as a clickable affordance:
  - `AdjustExistingFillet { fillet }` selects that feature and opens its radius field;
  - `ReduceRadius { max }` clamps the field's drag range to `max` and offers to apply it;
  - `RollBackOnly` offers rollback only.
- `Kernel(record)` → the same glyph, a different payload, and a "report" action.
- **Never offer "report" for `InvalidGeometry`.** This belongs in
  `visual-language.md` §10 (currently *Non-goals*) as an explicit non-goal, because it is
  a product rule, not a rendering detail.
- The UI must never parse `error` to decide which class it has. The enum is the truth;
  the glyph is presentation.

---

## 5. Stages and acceptance

| Stage | Work | Acceptance |
| --- | --- | --- |
| **F1** ✅ | `FailureKind` + `GeometryBackend::classify`; OCCT maps `InvalidInput` → domain and `Exception`/`NotDone` → kernel | A unit test per mapping; no signature changes; existing suites green |
| **F2** ✅ | `OperationFailure`, `mark_failed`, `DocumentObject.failure`; `getStatusString` unchanged | a failed fillet stores `InvalidGeometry`; a throwing `Build` stores `Kernel`; both still render `Invalid: …` |
| **F3** ✅ | Fillet/chamfer reasons and recoveries: `NonPositiveValue`, `EmptySelection`, `EdgeNotOnShape`, `RadiusExceedsLocalCurvature`; `max_fillet_radius` for `ReduceRadius` | each bad input produces its reason and, where possible, a working `max`; `AdjustExistingFillet` is produced when the edge is already filleted |
| **F4** ✅ | UI: `SESSION_HOLD(failure)`, `!` glyph, clickable recovery, report path for `Kernel` only | a test asserts a domain failure has no report affordance; a kernel failure does |
| **F5** ✅ | `containers::store` parity (boolean/compound keep the last good shape and a typed failure) | a failed `Cut` keeps the previous body and reports `InvalidGeometry` |
| **F6** ✅ | A kernel-abort guard at the seam: a degenerate input that OCCT aborts on is refused before the call (or the abort is caught), never presented as a host crash. The pre-check landed 2026-12-01 (`InvalidReason::DegenerateProfile`); the `BRepPrimAPI_*`/offset builder sweep landed 2026-12-08 (§5.10); the checked constructors and null-shape rejection shipped in `ferrocad_occt_cxx` 0.5.0 and are adopted here (§5.11) | a test revolves an edge lying on its own axis and gets `InvalidGeometry`, not a `SIGSEGV`; the process survives and an offset edge still revolves |

`F1` and `F2` are cheap and unblock everything. `F3` is where the real domain work is:
`RadiusExceedsLocalCurvature` and `AdjustExistingFillet` need kernel queries, not string
matching.

---

## 5.1 What landed (F1, 2026-11-01)

- `ferrocad_geom`: `InvalidReason { NonPositiveValue, EmptySelection, NullShape,
  EdgeNotOnShape, UnresolvableElement, Other(String) }`, `FailureKind { Invalid {
  reason, message }, Kernel { operation, message } }`, and a defaulted
  `GeometryBackend::classify` whose default is `Kernel` — the safe direction: an
  unclassifiable error is never blamed on the user.
- `ferrocad_occt`: `OcctBackend::classify` delegates to one auditable `classify` in
  `error.rs`. `InvalidInput` is the only domain case; `NotDone`, `Exception`,
  `WrongBackend` and foreign errors are `Kernel`.
- The `what` → `InvalidReason` mapping is guard-based over the closed set of literals the
  backend itself writes, with `Other` as the fallback so nothing is misfiled.
- Tests: `ferrocad_geom` has the default-classification test and the `Display` test;
  `ferrocad_occt` has one test per `OcctError` variant plus three end-to-end
  classifications. `cargo test -p ferrocad_occt --lib` → **78 passed**, up from 69.
- One correction to this document's premise: a **foreign edge no longer reaches
  `Build()`** (it is pre-rejected), so it classifies as `Invalid { EdgeNotOnShape }`.
  The kernel path is covered by a radius the kernel refuses (`NotDone`). Both are
  tested.

## 5.2 What the shared API surface exposed (F6, filed 2026-12-01)

The 2026-12-01 Part-surface round added `Shape.revolve` over the doorway's
`makeRevolution` verb. The contract first revolved a line segment **lying on its own
axis** (from `(0,0,0)` to `(10,0,0)`, about `X` through the origin). OCCT aborts the
process instead of answering `NotDone`:

- the verb reaches `OcctBackend::revolve`, which calls
  `BRepPrimAPI_MakeRevol(edge, axis, angle, true)`;
- the call never returns — the harness dies with `SIGSEGV` (signal 11), so no
  `GeomError` is produced and `classify` is never reached;
- an edge **offset** from the axis (say `(0,5,0)` → `(10,5,0)`) revolves correctly, so
  the trigger is a degenerate sweep, not the verb.

This is the `Kernel` class with the worst possible presentation: not a sentence the
user misreads, but an interpreter/process crash. It belongs in `F6`
([#40](https://github.com/ferrocad/ferrocad/issues/40)), not in the
surface code, because the guard has to sit where every kernel call crosses the seam
(and OCCT is not the only backend that can be handed degenerate input). F6 should:

1. reject an axis-parallel/degenerate revolve before the kernel call, with an
   `InvalidReason` the UI can steer from; and
2. audit the other `BRepPrimAPI_*` calls (pipe, loft, thickness, offset) for the same
   abort-instead-of-error shape, since `F6`'s acceptance is "the process survives",
   not "this one verb is fixed".

The surface itself is unaffected: `Shape.revolve` stays exposed, and `part_class.py`
pins both the non-degenerate and the refused case on both engines.

### 5.3 What landed for F6 (2026-12-01)

- **`InvalidReason::DegenerateProfile`** in `ferrocad_geom`, with a Display form
  ("the profile lies on the revolve axis") and an `invalid_reason` mapping in
  `ferrocad_occt::error` for the pre-check's wording.
- **`OcctBackend::revolve` pre-checks the swept radius** (`profile_leaves_axis`): it
  tests the vertices, then samples each edge's bounded curve, and refuses an input whose
  geometry never leaves the axis with `OcctError::InvalidInput` before
  `BRepPrimAPI_MakeRevol` is called. Sampling the edges matters: an arc whose endpoints
  sit on the axis still leaves it in between, and must revolve.
- **Two regression tests in `ferrocad_occt`**: the on-axis edge is refused and classifies
  as `DegenerateProfile`; an offset edge still revolves into one face.
- **The cross-engine contract gains the refusal**: `part_class.py` prints
  `degenerate revolve refused`, so both CPython and RustPython pin the typed error.

The `BRepPrimAPI_*`/offset builder audit landed 2026-12-08 (§5.10), and the checked
bindings that remove the last sampling gap shipped in `ferrocad_occt_cxx` 0.5.0
(§5.11).

## 5.4 What landed (F2, 2026-12-07)

- **`OperationFailure` and `Recovery` live in `ferrocad_geom`**, beside
  `FailureKind`/`InvalidReason`; `ferrocad_core` now depends on `ferrocad_geom`
  to store `DocumentObject.failure`. A new shared crate would have had to move
  `InvalidReason` too; beside the seam, `OperationFailure::from_kind` is one
  function. (Reversed 2026-12-08: all five moved to `ferrocad_types::failure`
  and `ferrocad_core` dropped the seam dependency — §5.8.)
- **`Recovery::AdjustExistingFillet { fillet: String }`** names the feature by
  its document name (§3.3): it survives serialization and needs no object-id
  plumbing above the seam.
- **`GeometryBackend::kernel_name()`** (default `"unknown"`) fills
  `StandardFailureRecord.kernel`; the OCCT backend reports `"OCCT"` and the wasm
  host `"OCCT (wasm)"`. It is host-local metadata, not an ABI op.
- **`DocumentObject.failure: Option<OperationFailure>`** and
  `Document::mark_failed`. `invalid`/`error` stay as the FreeCAD projection, so
  `getStatusString` is unchanged. A successful execute, `mark_invalid` and
  `mark_invalid_with` all clear the typed value.
- **`Part::Fillet`/`Part::Chamfer`** classify their failure through the active
  backend: the workbench's own radius check is
  `InvalidGeometry { NonPositiveValue }`, the kernel's refusal is
  `Kernel { operation: "fillet", kernel: "OCCT", .. }`. The last good shape is
  still kept.
- Tests: `ferrocad_core`'s `a_typed_failure_is_kept_and_cleared`; the two
  `dress_up` regression tests now assert the typed class. `crates.yml` and §2.1
  publish `ferrocad_geom` before `ferrocad_core`.

## 5.5 What landed (F3, 2026-12-07)

- **Reasons.** `InvalidReason` gained `FilletOnFilletEdge` and
  `RadiusExceedsLocalCurvature`, with Display forms the UI can render. The
  reason set is still produced at the seam; `ferrocad_part` is the caller that
  adds the recovery it knows.
- **Typed input reasons in `dress_up`.** `rebuild` now returns
  `(InvalidReason, String)`: no base or no edges → `EmptySelection`, a name the
  base shape does not carry → `EdgeNotOnShape`, a missing base shape →
  `NullShape`, and the radius/distance pre-check stays `NonPositiveValue`. The
  prose is unchanged, so `getStatusString` reads as before.
- **`max_fillet_radius`.** A new defaulted `GeometryBackend` method answers “the
  largest radius up to this one that builds”. The default bisects the backend's
  own `fillet` (halve to a working radius, then bisect), so it is backend-neutral
  and needs **no new wire op**: the wasm host inherits it over its existing
  `fillet` proxy. A backend with a direct kernel query can override it.
- **`ReduceRadius`.** When the kernel refuses a positive fillet radius, the
  workbench probes `max_fillet_radius`. A smaller working radius proves the
  failure was the size of the round, so it records
  `InvalidGeometry { RadiusExceedsLocalCurvature, ReduceRadius { max } }` and the
  suggestion builds. If nothing smaller works, the original `Kernel` record is
  kept — the classes never trade places.
- **`AdjustExistingFillet`.** When the base object is itself a `Part::Fillet` and
  a selected edge lies on the face that fillet **generated**, the rebuild is
  refused as `FilletOnFilletEdge` with
  `AdjustExistingFillet { fillet: <base name> }`. Detection is door-neutral: the
  base's stored lineage names the generated face (its reverse-map producer is not
  itself), and the selected edge name is compared with that face's edges. A
  carried-through edge of the same body still fillets.
- **Done-but-null guard.** `topology::fillet`/`chamfer` now reject a
  `Shape().IsNull()` result even when `IsDone()` is true, so the probe cannot be
  fooled by a null shape and the null never reaches a later boolean (#58).
- Tests: `ferrocad_geom` 24 (including the bisection against a mock backend),
  `ferrocad_part` 172 (empty selection, missing edge reason, the max-radius
  recovery, and fillet-on-fillet including an allowed carried-through edge),
  `ferrocad_occt_conformance` 2, `ferrocad_shell_pywasm` 8. The geom unit tests
  moved to `crates/ferrocad_geom/src/tests.rs`.

## 5.6 What landed (F4, 2026-12-07)

- **`FailureView`** in `ferrocad_shell_api` reduces `OperationFailure` to the UI
  vocabulary: `class` (`Invalid`/`Kernel`), `reason`, `message`, the typed `recovery`
  and the kernel record. It is the one value the surfaces read; nothing parses the status
  text to choose a class.
- **The affordance rule is in the value, not the renderer.**
  `FailureView::offers_report()` is true only for `Kernel`;
  `FailureView::actions()` returns a steer for `InvalidGeometry`
  (`AdjustExistingFillet`, `ReduceRadius`, `RollBack`) and only `Report` for `Kernel`.
  `FailureView::glyph()` is the visual language's `!`.
- **`SESSION_HOLD(failure)`** is `ShellModel::status_failure`. `note_failure` records the
  status, forces the class to `Error` and stores the value; `note_status` clears it, so a
  later action cannot inherit a stale card. The toast copies it into
  `Toast::failure`, and `Toast::actions()` is the card's affordance list.
- **The card.** The status toast renders `!` in `SUBTRACT_COLOR` for a failure (the
  `✕` stays for an untyped error) and one chip per action. `AdjustExistingFillet`
  selects the named feature; `ReduceRadius` writes the suggested radius through
  `AppBackend::set_property`; `RollBack` runs `App_Undo`; `Report` copies the record
  to the clipboard and the console. There is no report path for a domain error, by
  construction and by test.
- **The seam.** `AppBackend::object_failure(object)` (default `None`) lets the shell ask
  the document for the typed value after a refused interaction, and `ApplyResult.failure`
  carries one the backend captured before it rolled a feature back. The document backend
  answers from `DocumentObject.failure`; a backend with no typed failures keeps the
  old string toast.
- **The script half.** The CPython `DocumentObject.Failure` returns the same value as
  JSON (`present::failure_json`), and `_apply_dress_up`/`_edit_dress_up` read it **before**
  `abortTransaction` and put it in the interaction result, which
  `ApplyResult.failure` decodes. The browser's RustPython document is read-only, so its
  dress-up commits are the Rust engine's and take the capture above. A
  `ferrocad_shell_doc` round-trip test decodes the JSON into `FailureView`, so the two
  shapes cannot drift. All three doors now show the typed card.
- Tests: `ferrocad_shell_api` 79 (the affordance rule: domain → no `Report`, kernel →
  `Report`), `ferrocad_shell_core` 347 (the toast carries the actions),
  `ferrocad_shell_doc`'s `failure_view` round-trip (the binding JSON decodes into the
  shell view), and the `ferrocad_parametric` suites (the rollback contract still holds
  and a refused `_interaction` carries `failure.class == "Invalid"`). The radial-menu
  arc and the 3-D edge badge are the same value's remaining readers; they are not built.
- `visual-language.md` §5 records the failure hold and §10 records the product
  non-goal: **never** a report affordance for a domain error.

## 5.7 FreeCAD conformance check (2026-12-07)

Checked against upstream's error-state model (`ObjectStatus::Error`,
`isError`/`isValid`, the recompute log, `getErrorDescription`, queue filtering):

| FreeCAD behaviour | FerroCAD | Status |
| --- | --- | --- |
| `ObjectStatus::Error`; `isError`/`isValid` | `DocumentObject.invalid`; Python `obj.isValid()` is `!invalid` | aligned |
| `State` includes `"Invalid"` | `present::object_state` → `["Invalid", "Touched"]` | aligned |
| `getStatusString` → `Invalid: <text>` | `present::object_status` | aligned (unchanged) |
| recompute logs a reason | `mark_invalid_with`; `Document::error_description`; Python `Document.getErrorDescription(obj)` | aligned (the text lives on the object, not a document log) |
| `resetError()` on success | `execute_object`'s reset and the recompute success branch clear `invalid`/`error`/`failure` | aligned |
| failed feature + transitive dependents dropped from the queue | `recompute` blocks dependents (`block_dependents`, FreeCAD's `getInListEx`) | aligned; dependents stay dirty for a later recompute |
| recompute log not persisted | `error` is never persisted | aligned |
| Error bit serialized (reopens as `Invalid`) | **not persisted**; `from_saved` marks registered objects `must_execute`, so the next recompute re-derives the failure | deliberate difference: a loaded document shows `Touched`, not `Invalid`, until that recompute |
| a failed feature does not stop unrelated branches | **expression errors abort the walk** (`recompute` returns `Err`); execute failures continue | difference; revisit when the UI consumes `OperationFailure` |
| `setError`/`resetError`/`purgeError` | `mark_invalid`/`mark_invalid_with`/`mark_failed` + execute reset | core only (no Python setter), as intended |

The last two rows are decisions, not oversights: persisting the error bit means
inventing a status attribute in the FCStd writer, and continuing past an
expression error changes the `recompute` contract (it currently surfaces the
error to Python). Both are worth revisiting with F4's consumer.

## 5.8 The failure vocabulary moved to `ferrocad_types` (2026-12-08)

F2 declared `OperationFailure`/`Recovery` beside the seam and made
`ferrocad_core` depend on `ferrocad_geom`. That contradicted
[`architecture.md`](../../../developer/architecture.md) ("`ferrocad_core` stays
geometry-agnostic and does **not** depend on `ferrocad_geom`") and made the pure
document model look like it knew the kernel. The F4 follow-up reversed it:

- `InvalidReason`, `FailureKind`, `OperationFailure`, `Recovery` and
  `StandardFailureRecord` now live in `ferrocad_types::failure`. They are plain
  values (`String`, `f64`, `&'static str`) with no shape, document or kernel type.
- `ferrocad_geom` re-exports them, so **the trait, the OCCT and wasm backends and
  `ferrocad_part` keep naming `ferrocad_geom::{InvalidReason, FailureKind, …}` with
  no source change.** `ferrocad_shell_api`, which already depended on
  `ferrocad_types`, names them there.
- `ferrocad_core` depends on `ferrocad_types` only; `DocumentObject.failure` and
  `present::failure_json` import the vocabulary from there.
- `ferrocad_shell_doc`'s `failure_view` test builds the value from
  `ferrocad_types` (a dev-dependency), not the seam.
- The crates.io publish order no longer constrains `core` to follow `geom`;
  `ferrocad_types` already precedes both.

## 5.9 What landed (F5, 2026-12-08)

- **`containers::store` matches `dress_up::store`.** A failed boolean or compound
  keeps the last good `Shape` and calls `Document::mark_failed` with the typed
  failure and the prose reason; it no longer blanks the output. A feature that
  never built still has no shape to keep, so its output stays empty.
- **Document-level rejections are `InvalidGeometry`.** A missing or empty
  `Base`/`Tool`/`Shapes`/`Links`, a multi-fuse with fewer than two shapes, and a
  linked object with no shape map to `EmptySelection`, `NullShape` or `Other` (the
  dangling name, verbatim). Kernel refusals still classify through
  `GeometryBackend::classify`, so a kernel defect stays `Kernel`.
- **Tests split out of `lib.rs`** into `crates/ferrocad_part/src/tests.rs` (the
  same shape as `ferrocad_geom`'s), and the new cases pin F5: a failed `Cut` keeps
  its previous body and reports `InvalidGeometry`; a failed compound keeps its
  solids; a refused multi-fuse and a tool-less boolean report `EmptySelection`
  with an empty output. `cargo test -p ferrocad_part --lib` → **174 passed**.

## 5.10 F6's builder audit (2026-12-08)

The `revolve` pre-check stays; the rest of the `BRepPrimAPI_*` surface is now
guarded at the seam too. The `_new` shims are not `Result`-returning, so an OCCT
`Standard_ConstructionError` inside one crosses a `noexcept` boundary and aborts
the process instead of leaving `IsDone()` false.

- **`make_box`**: length/width/height must be positive and finite.
- **`make_cylinder`**: radius and height positive and finite; the direction is
  finite and non-zero (`axis_from`, shared with `make_cone`).
- **`make_sphere`**: radius positive and finite.
- **`make_cone`**: height positive and finite; radii finite and non-negative, and
  not both zero (a cone may taper to a point at either end).
- **`revolve`**: a zero angle is refused alongside the zero/non-finite axis and
  the on-axis profile.
- **`offset_shape`** (`Shape.makeOffsetShape`, also the thickness path): a
  non-finite distance or a non-positive/non-finite tolerance is refused before
  `PerformByJoin`.

Pipe (`shape_ops::pipe`) and loft already used safe `Option`/checked shims, so
they needed no guard. Every new message maps to
`InvalidReason::NonPositiveValue` (the mapping gained `negative` and
`both be zero`).

Tests: `ferrocad_occt`'s `primitive_guard_tests` (95 in the crate) pin one refusal
per builder, a zero-angle revolve, a non-finite offset, and that valid primitives
(including cones tapering to a point) still build. `cargo test -p ferrocad_occt
-p ferrocad_occt_conformance -p ferrocad_part -p ferrocad_part_py
-p ferrocad_shell_pywasm` is green.

The constructors and `Shape()` were still unchecked on the fork at that point, which
is why the pre-checks above were mitigation rather than a guarantee. That gap closed
in `ferrocad_occt_cxx` 0.5.0 (§5.11).

## 5.11 Checked primitive bindings, adopted (2026-12-08)

`ferrocad_occt_cxx` 0.5.0 (fork PR
[#3](https://github.com/ferrocad/ferrocad_occt_cxx/pull/3), tagged `v0.5.0`) closes
the last sampling gap:

- `BRepPrimAPI_Make{Box,Cylinder,Sphere,Cone,Revol,Prism,Torus}_new` return
  `Result<UniquePtr<…>>` through `construct_unique_checked`, so a constructor raise
  arrives as `cxx::Exception` instead of `std::terminate`.
- `Shape()` became `BRepPrimAPI_Make*_shape`: it builds under `occt_guarded`,
  requires `IsDone()` and returns `Err` for a null shape. The null case is what F6
  actually hit — an on-axis revolve reports a *done* build with a null shape, and the
  fault happened in the downstream `ShapeType()`.
- `ferrocad_occt` (and `ferrocad_occt_wasm`) pin 0.5.0, and every primitive call
  site uses the checked pair, mapping the error through
  `occt_exception(operation, …)`. The domain pre-checks stay: they turn the same
  input into `InvalidReason::DegenerateProfile`/`NonPositiveValue` instead of a
  `Kernel` exception.
- Tests: `ferrocad_occt` 95, the conformance suite, `ferrocad_part` 174, the
  `ferrocad_part_py` and `ferrocad_shell_pywasm` suites and `ferrocad_parametric`
  are green. (`ferrocad_shell_pywasm`'s `mods` suite has a pre-existing race on the
  process-global overlay registry; it passes with `--test-threads=1`.)

The fork release closes #79, and this adoption closes #40.

---

## 6. Open decisions

1. **Where `OperationFailure` lives.** **Decided (F2), revised 2026-12-08:** the
   whole failure vocabulary (`InvalidReason`, `FailureKind`, `OperationFailure`,
   `Recovery`, `StandardFailureRecord`) lives in `ferrocad_types::failure` and is
   re-exported by `ferrocad_geom`. `ferrocad_core` depends on `ferrocad_types`
   only, so the document stays kernel-free (§5.8).
2. **`FilletRef` shape** (§3.3). **Decided (F2):** a document name (`String`),
   resolved by the UI; it survives serialization.
3. **Is the kernel record persisted?** Today `error` is explicitly never persisted. A bug
   report needs the record at the moment of failure; keeping it out of `.fcstd` is right,
   but the report path must be able to capture it before the next recompute.
4. **Does a kernel failure keep stale geometry too?** Current answer: yes for dress-up,
   because blanking is the worse outcome. Revisit if a wrong-but-visible body is judged
   more misleading than a missing one.

---

## 7. Non-goals

- The sketch solver's solved/failed/over-constrained state. It needs the same *channel*
  and is the second consumer of `F2`, but the reasons are different.
- OCCT 8's `Standard_Failure : std::exception`. It changes the catch, not the model; see
  [`../research/occt-8-upgrade.md`](../../research/occt-8-upgrade.md).
- Retrying or auto-repairing geometry without user consent. A recovery is a proposal.

---

## 8. Close-out (2026-12-08)

Every stage is built and shipped; this spec is archived here.

| Stage | Delivered | Where |
| --- | --- | --- |
| F1 | `FailureKind` + `GeometryBackend::classify` (unknown → `Kernel`) | `ferrocad_types::failure` (re-exported by `ferrocad_geom`), `ferrocad_occt::error` |
| F2 | `OperationFailure` stored on `DocumentObject`; `invalid`/`error` stay the FreeCAD projection | `ferrocad_core::document` (`mark_failed`) |
| F3 | typed fillet/chamfer reasons, `max_fillet_radius`, fillet-on-fillet detection | `ferrocad_part::dress_up`, `ferrocad_geom` |
| F4 | the `FailureView` hold, the `!` glyph and action chips, fed by all three doors | `ferrocad_shell_api`/`_core`/`_doc`; CPython `DocumentObject.Failure` JSON |
| F5 | containers keep the last good body and report `InvalidGeometry` | `ferrocad_part::containers::store`; tests in `src/tests.rs` |
| F6 | builder guards for domain reasons, plus checked primitive bindings (no abort, no null shape) | `ferrocad_occt::backend`; `ferrocad_occt_cxx` 0.5.0 |

**Gates.** `ferrocad_occt` 95, the OCCT conformance suite, `ferrocad_part` 174,
`ferrocad_shell_api` 79, `ferrocad_shell_core` 347, `ferrocad_shell_doc`'s
`failure_view` round-trip, `ferrocad_parametric`, and the `part_class_contract`
suites on both CPython and RustPython.

**Layering.** The vocabulary is `ferrocad_types::failure`; `ferrocad_geom`
re-exports it for the seam, and `ferrocad_core` depends only on `ferrocad_types`
(§5.8).

**Reopen triggers.**

- A workbench needs a new reason: add it to `InvalidReason` and the
  `invalid_reason` mapping; the UI steers from the `Display` text today, and a
  structured recovery can be added beside it.
- A new kernel verb can throw or return a null shape: add its checked twin to
  `ferrocad_occt_cxx` rather than calling the raw binding (the F6 pattern).
- Persisting the failure record (decision 3) needs an FCStd status attribute.
- A wrong-but-visible stale body judged worse than a missing one (decision 4):
  `containers::store` and `dress_up::store` are the one place to change.
