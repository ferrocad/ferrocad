# Active task specs

Status: index (2026-12-01). These are the specs that still have open work or an open
decision. Completed specs moved to [`../record/tasks/`](../record/tasks/README.md).

The 2026-12-01 rotation closed the cross-runtime API round: the shared `Part` and `Mesh`
surfaces, the geometry value classes and the generated JS facade are in (see
[`../backend-parity-status.md`](../backend-parity-status.md)), and mod events are built on
all four runtimes. The open work below is the demand-driven long tail, the release gate and
the kernel safety items.

- [simplecad-bringup.md](simplecad-bringup.md) — **the SC0–SC8 cut of P1.** Triage the
  failures, exact `ShapeType`, `makeWireString` on `skrifa`/`harfrust`, the GUI
  classification, the S4.4–S4.6 view half, the workflow acceptance and the final
  re-bucketing. **P1 is closed:** SC0–SC8 are done. The later P2 seam rounds took the
  baseline to **1032/6/9/7**, with every failure attributed (no P2 or P3 / 6 documented
  test assumptions).

- [opening-a-large-model.md](opening-a-large-model.md) — **the open/sync budget.** Stages 1
  and 2 landed (the `.FCStd` payloads restore in parallel, `open` 5.9 s → 1.8 s, the 900a
  assembly 13.5 s end to end); what is left is `BRepMesh`, why a coarser first mesh only
  recovers a third, and the order to fix it. Stages 1–5.

- [operation-failure-modelling.md](operation-failure-modelling.md) — **typed, recoverable
  failures.** `OperationFailure::{InvalidGeometry, Kernel}` at the geometry seam, the
  `FilletRef`/`Recovery` affordances, the `SESSION_HOLD(failure)` payload and the
  never-report rule for domain errors. **F1–F6 landed** (F1 2026-11-01; F2–F4
  2026-12-07; F5–F6 2026-12-08). **F6** (filed 2026-12-01,
  [#40](https://github.com/ferrocad/ferrocad/issues/40)) closed the kernel-abort class:
  degenerate primitive input returns a typed error instead of a `SIGSEGV`, via the
  pre-checks and the checked `ferrocad_occt_cxx` 0.5.0 constructors/`*_shape`.

- [brep-kernel-benchmark.md](brep-kernel-benchmark.md) — **tier 2 of the kernel contract:** 18
  end-to-end B-rep cases (build → measure → downstream edit → STEP round-trip) run through
  `GeometryBackend`, so tolerance failures, topological collapses and chaining bugs show up
  where the 129 per-op conformance checks cannot see them. **K0–K6 landed 2026-12-06**
  (native 18/18: B-01…B-06, F-01, S-02, N-01, N-03 green; F-02…F-05, S-01/S-03 and
  N-02 typed refusals; N-04 rebuild chain green). The wasm floor is all 18 cases,
  pinned in `tests/kernel.rs`; ABI 3 carries typed guest errors so the
  `MayRefuse` cases keep their operation over the doorway.

- [mod-events.md](mod-events.md) — **the mod boundary.** A fixed low-frequency event set
  the host advertises and explicit `FerroCAD.subscribe`. **Built 2026-12-02 on all four
  runtimes** (all four ids; `FerroCAD.subscribe` for both Pythons, `onDocumentEvent` for JS,
  `ferrocad_on_event` for a wasm bundle). Only the deferred mod-to-mod bus (capability
  graph, ordering, teardown) is open, with a named trigger.

- [python-api.md](python-api.md) — **one Python API over two bindings.** The shared
  document operations, the typed property protocol and read half, `execute`, the shared
  `FreeCAD._shared` class, the cross-engine guard and the signature manifest are in. The
  **surface round (2026-12-01)** added the geometry value classes, a `Shape` wrapper for
  every producer/read verb, and the `Mesh` mutators/segments — all shared source pinned on
  both engines. What remains is the desktop native `Part` deletion (the Strangler-Fig tail;
  the browser's native classes are already gone) and demand-driven features (three-point
  arcs, surface constructors, `ElementMap`, filesystem I/O). Design:
  [`../../developer/architecture/python-api.md`](../../developer/architecture/python-api.md).

- [ux-research.md](ux-research.md) — the interaction questions **U1–U7** (draw path, active
  action, snap feedback, plane affordances, wheel verbs, numeric entry, walkthroughs), each
  with a method and an acceptance, and a decision log to fill.

- [creation-tools-ownership.md](creation-tools-ownership.md) — should a polyline be a core
  default that mods can override, or an edition/mod choice? A decision task (**X1–X4**).

- [polyline-vertex-editing-and-active-tool-hud.md](polyline-vertex-editing-and-active-tool-hud.md)
  — edit a placed vertex while the tool is still open, and one dielectric active-action
  surface. Built on 2026-10-29; the numeric-entry tail is carried in P4.

- [workplanes.md](workplanes.md) — the plane state model and the visual hierarchy's four
  slices. Built; the remaining gaps are named in §8 and carried in P4 SK4.

- [text-and-3d-text.md](text-and-3d-text.md) — what is kernel-free about text, why a wire
  extrudes to a shell but a face to a solid, and why there is no DPI or point size in the
  geometry path. A recorded design, not open work.

- [stroke-units.md](stroke-units.md) — **decided, not open work.** Viewport strokes are
  device pixels (gpui interop); a logical-pixel/UI-scale option was considered and deferred,
  with the reasons and the reopening plan.

Completed specs — `backend-parity`, `host-backends`, `wasm-shell`, `script-api`,
`transform-session`, `tool-loadout` and the earlier work — are indexed in
[`../record/tasks/`](../record/tasks/README.md). The open work is tracked in
[`../TODO-15-11-2026.md`](../TODO-15-11-2026.md) and the standing design notes under
`architecture/`, `interaction/`, `viewport/` and `workbenches/`.

A new spec belongs here when work is large enough to need its own design, checklist and
acceptance, and is still in progress. When the last checklist item lands, move the file
to `record/tasks/`, add it to that index, and leave only its open tail in the backlog.
The label convention is in [`../labels.md`](../labels.md).
