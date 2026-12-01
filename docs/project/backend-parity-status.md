# Backend parity status: scripting runtimes and API surface

Status: reference (2026-12-01). Companion to [`../architecture.md`](../architecture.md),
[`host-backends.md`](host-backends.md), [`python-api.md`](python-api.md), and
[`script-api.md`](script-api.md).

FerroCAD does **not** have full feature parity across its four scripting runtimes, and
does not target parity on legacy desktop-only surfaces (such as Coin/`pivy`). What has
landed is **architectural alignment and single-contract parity on the shared spine**:

- **Document and handle semantics live once** in `ferrocad_core` (pure typed Rust) and
  `ferrocad_doc_api` (`core` + `protocol` + `serde_json`, shell-free).
- **Browser duplication is gone**: `ferrocad_shell_pywasm/src/native_shapes.rs` has zero
  `pyclass` definitions left, and `native.rs` dropped `PyDocument`/`PyDocumentObject`
  (−1,134 lines) in favour of `FreeCAD._shared` over `ferrocad.dispatch`.
- **CPython vs. RustPython** is now a demand-driven surface-area gap (the desktop's
  long tail of upstream FreeCAD methods), not two diverging implementations.
- **Python vs. JS / Wasm** is now a runtime-capability gap, not a facade one: the
  generated JS facade (`ferrocad.doc` / `.Part` / `.Mesh`, one function per schema verb)
  is installed by both JS hosts, so an addon no longer spells request objects. What JS
  and Wasm still lack is interactive tools, manipulators, custom recompute hooks and
  event subscriptions.

---

## 1. The four runtimes at a glance

| Runtime | Hosts | Engine doorway | Public API layer |
| --- | --- | --- | --- |
| **CPython** (`ferrocad_shell_python`) | Desktop (default primary) | Direct Rust (`ferrocad_py`) + `ferrocad.call`/`dispatch`, `Part.call`, `Mesh.call` | Shared `python/FreeCAD` facade + native desktop superset (`ferrocad_py`, `ferrocad_part_py`, `ferrocad_mesh_py`) |
| **RustPython** (`ferrocad_shell_pywasm`) | Browser (default primary), Desktop (`--script-host=pywasm`) | `ferrocad.call`/`dispatch`, `Part.call`/`_mesh_binary`/`_release`, `Mesh.call`/`_release` | Shared `python/FreeCAD` (`FreeCAD._shared`), `python/_part_shared.py`, `python/_mesh_shared.py` |
| **JavaScript** (`ferrocad_shell_js`) | Browser (`WebPage`), Desktop (`EnginePage`/QuickJS, subordinate) | JSON `window.ferrocad.call` + `overlay()` / `view()` / `dialog()` | Generated facade `ferrocad.doc` / `.Part` / `.Mesh` (one function per verb) over the raw doorway |
| **Wasm addons** (`ferrocad_addon_*`) | Browser (`loader.js`); Desktop (`wasmi`, planned) | Packed `(ptr, len)` JSON import `ferrocad.call` (read-only unless manifest grants writes) | Raw JSON doorway; sandboxed with fuel metering |

*(The fifth configuration, `?runtime=plain` / `--script-host=plain`, embeds no script
runtime and answers through `DocumentBackend` + `PartEngine` alone.)*

---

## 2. Capability matrix

| Capability | CPython (Desktop) | RustPython (Browser / `pywasm`) | JS (`WebPage` / QuickJS) | Wasm Addons |
| --- | --- | --- | --- | --- |
| **Document & typed properties** | Native `ferrocad_py`; shares `core::ops` & `present` | `FreeCAD._shared` over `ferrocad.dispatch` (identity cache, typed values, tagged handles) | `ferrocad.doc.*` (generated facade; `.call`/`.dispatch` still available) | Raw `ferrocad.call` JSON verbs (write-gated by manifest) |
| **Document lifecycle** | `newDocument`, `openDocument`, `closeDocument`, `save`/`saveAs`, `FileName` | Host-owned (`new`/`open`/`close` refused); `Meta`/`settings` via native hooks | Host-owned | Host-owned |
| **Undo / transactions** | Grouped `openTransaction` / `commitTransaction` / `abortTransaction`; `undo`/`redo`; undo names | Grouped `openTransaction` / `commitTransaction` / `abortTransaction` over the same core stack; `undo`/`redo`; one undo step per group | 1 undo step per write | 1 undo step per write |
| **DAG & object helpers** | `InList`, `OutList`, `touch`, `purgeTouched`, `ActiveObject` | `InList`/`OutList` (`links`), `touch()`/`purgeTouched()`; `ActiveObject` is host selection state (`None`) | Not exposed | Not exposed |
| **Custom recompute (`FeaturePython`)** | Full (`proxy.execute(obj)`) | Full (`proxy.execute(obj)` via `_recompute` hook) | `onRecompute(names)` between doorway passes (`Part::FeaturePython` is a registered script feature; bounded at 64, like the Python halves) | `ferrocad_on_recompute(names)` in the same loop |
| **`Part` geometry** | Full ~46k-line superset (~182 members: curves, surfaces, loft, STEP/BREP I/O, `ElementMap`) | `_part_shared`: primitives, booleans, transforms, 8 topology subclasses, B-Rep explorer, `makeFillet`/`makeChamfer`, `Part.show`, the geometry value classes (`Point`, `LineSegment`, `Circle`, `ArcOfCircle` incl. the three-point form, `Ellipse`, `ArcOfEllipse`, `BSplineCurve`, `Plane`, `Cylinder`, `Sphere`) with `toShape()`, and a `Shape` wrapper for every producer/read verb (`toNurbs`, `sewShape`, `makeWires`, `makeLoft`, `revolve`, `scale`, `mirror`, tolerances, sampling) | `ferrocad.Part.*` (generated: every `part` verb, handles as `{$:"shape",id}`) | Same doorway; no Wasm `Part` SDK yet |
| **Fast display tessellation** | `Shape.mesh(binary=True)` + `Part._mesh_binary` (memoised `TessellationCache`) | Same `Part._mesh_binary` over `TessellationCache` | `stageMeshes` / `overlay()` JSON | `stage_meshes` JSON |
| **`Mesh` & `MeshPart`** | Full mutable `Mesh` (`decimate`, `harmonizeNormals`, segments, I/O) + `MeshPart` | `_mesh_shared`: construction (incl. `(points, facets)`), queries, copy-on-write mutators (`decimate`, `harmonizeNormals`, dedup, `fixDegenerations`), `Placement`, segments, validity flags, `obj.Mesh` handles, `MeshPart.meshFromShape` (shared weld) | `ferrocad.Mesh.*` (generated: every `mesh` verb); `MeshPart.meshFromShape` is the shared Python helper | Same doorway |
| **View state (`ViewObject`)** | Native `ViewObject` + `python/FreeCAD/_view_style.py` | Native `PyViewObject` owned by `_shared` via weakref + property forwarding (`box.Visibility = False`) + `_view_style.py` | Not exposed as object API | Not exposed |
| **Viewport `Tool`s & snapping** | Full (`ferrocad_stage_py` + `FreeCADGui.Snapper`) | Full (`native_stage.rs` + shared `draft.py` + `RemoteTool`) | Page tool hooks (`tool`/`toolEvent`/`toolKey`/`toolCommand` behind a `js:<name>` id); snapping is the shell's | Bundle tool exports (`ferrocad_tool*` behind a `wasm:<name>` id), through the same shared JSON tool |
| **Manipulator commits (`apply_interaction`)** | Full via `FerroCAD.register_interaction_provider` | Full via same shared `FerroCAD` hooks | `manipulatorSpecs` / `applyInteraction` / `manipulatorProbe` on the page object, the same JSON wire form a Python mod declares | `ferrocad_manipulator_specs` / `ferrocad_apply_interaction` / `ferrocad_manipulator_probe` (same wire form) |
| **Commands, dialogs, providers, `Settings/*`** | Full shared `FreeCADGui` / `FerroCADGui` | Full shared `FreeCADGui` / `FerroCADGui` | Commands, dialogs, view requests, providers (`HostChain` merged) | Commands only; no provider/grid hooks |
| **Qt `.ui` forms** | Full (`ferrocad_ui_py` over `ferrocad_ui::state`) | Full (`native_ui.rs` over same `ferrocad_ui::state`) | Not supported | Not supported |
| **Coin (`pivy`) scenes** | Full (`ferrocad_inventor_py`) | Subset (`native_coin.rs`: shipped Coin/WGSL mods + `ViewObject.RootNode`; no `SoType.fromName`, camera/events) | Not supported (uses declarative `overlay()`) | Not supported |
| **Event subscriptions (`mod-events`)** | `FerroCAD.subscribe` / `FerroCAD.events` for all four ids | same shared `FerroCAD` registry | `onDocumentEvent(id, payload)` for all four ids | `ferrocad_on_event` for all four ids |

---

## 3. What is one implementation (guaranteed parity)

These layers cannot drift across runtimes without failing CI:

- **Pure domain invariants (`ferrocad_core`)**: document graph, typed `ops`, `present`
  (editor-text formatting and coercion), `drawable`/`effective_color`/`origin`,
  `object_state`/`object_status`, and transport-neutral `ExtensionData::tag`/`meta`.
- **Universal value & handle doorway (`ferrocad_doc_api`)**: `DocApi::handle`,
  `value_to_property`/`property_to_handle_value`, the type-checked `HandleId` registry
  (per-read fresh handles so `__del__`/`_release` cannot alias a stored property;
  mismatched `shape`/`mesh` handle assignments fail with a type error), the transaction
  scope (`openTransaction`/`commitTransaction`/`abortTransaction` around the core stack,
  with events buffered until commit), and the DAG/touch reads (`links`, `touch`,
  `purgeTouched`).
- **Shared geometry helpers**: `ferrocad_part::geometry` (`makeFillet`/`makeChamfer`,
  primitives, booleans, transforms, tessellation) and `ferrocad_mesh::{doorway,
  Mesh::from_tessellation}` are called by both the doorways and the desktop PyO3 crates.
- **Shared Python host & facades**: `ferrocad_python_host::PythonHost<R>` (all 35
  `ScriptHost` methods), `python/ferrocad_shell`, `python/FreeCAD`, `python/FreeCADGui`,
  `python/FerroCAD`, `python/_part_shared.py`, `python/_mesh_shared.py`, and
  `ferrocad_ui::state`.
- **The generated JS facade**: `crates/ferrocad_shell_js/src/facade.js` (plus
  `facade.d.ts`), one function per schema verb, installed by both JS hosts after the
  kernel; `tools/script_api.py --check` fails when a verb reaches
  `contracts/script-api/*.json` without reaching it.
- **Cross-engine CI contracts**:
  - `contracts/python-api/object_api.py` (document doorway + `call`/`dispatch` equivalence)
  - `contracts/python-api/part_api.py` and `part_class.py` (`Part` verbs, 8 topology
    subclasses, `makeFillet`/`makeChamfer`, `Vector`/`Placement`/`BoundBox` wrapping)
  - `contracts/python-api/mesh_class.py` (`Mesh` queries, `MeshPart.meshFromShape`
    parity, `obj.Mesh` round-trip, mismatched handle refusals, `__del__`/`_release`)
  - `contracts/script-api/*.json` + `tools/script_api.py --check` (schema and manifest
    gates)
  - `contracts/python-api/shared-classes.json` (presence gate: the members and
    signatures `Part._shared`, `Mesh._shared` and `FreeCAD`'s shared classes declare)

Measured browser impact of adopting `FreeCAD._shared` (release, 2026-12-01): `doc.Objects`
dropped from ~734 µs to **11.3 µs**, `doc.getObject` to **9.9 µs**, property reads to
**18.2 µs**, and property writes from ~647 µs to **36.7 µs**.

---

## 4. Remaining gaps

### A. Structural parity gaps (Python)

1. ~~**Macro-level transactions in `ferrocad_doc_api`.**~~ Done: `openTransaction`
   books the core transaction, write verbs join it (no per-verb commit), and
   `commitTransaction` releases one undo step; `abortTransaction` reverts it. Events are
   buffered until commit so an aborted edit is never announced. `undo`/`redo` and
   `UndoNames`/`RedoNames` are exposed too (the shell's `App_Undo`/`App_Redo` need them).
   A verb that fails inside a group leaves the group open for the caller's error path; the
   grouping controls are non-writes, so a read-only host refuses the *edit*, not the
   group. `object_api.py` pins grouping + undo/redo on both engines; `doc_api/tests/
   transactions.rs` covers the doorway.
2. ~~**DAG & object helpers.**~~ Done: `links` answers `obj.InList`/`obj.OutList`
   from the core dependency edges (links and expressions both count), and `touch` /
   `purgeTouched` are write verbs (`touch("")` marks without scheduling a rebuild, as on
   the desktop). `ActiveObject` stays host selection state (`None` in the doorway), and a
   fixed payload cannot answer `links` (no dependency graph).
3. ~~**`UndoCount` / `RedoCount` cost.**~~ Done in `77c55f8`: the `document` verb takes
   `objects: false`, so a history read answers the header alone (11.0 µs, was 188 µs).
4. ~~**Presence manifest scope.**~~ Done: `shared-classes.json` (schema 2) covers every
   shared module, not only `_part_shared` — `Part._shared`, `Mesh._shared`, and
   `FreeCAD`'s `_SharedObject`/`_SharedDocument` (plus `ParameterGrp` and the facade's
   own functions). A member renamed or removed in any of them fails
   `tools/script_api.py --check` even when no behavioural contract exercises it, and the
   tool refuses a source whose declared `extra` class has vanished from the module.

All four are closed. What remains is demand-driven surface area (§B, the desktop's
native `Part`/`Mesh` long tail); §C is closed too.

### B. Demand-driven surface area (Strangler Fig backlog)

These live natively in desktop `ferrocad_part_py` and `ferrocad_mesh_py` and are pulled
into the shared doorways only when a browser, JS, or Wasm workbench needs them:

- **`Mesh`** — done: construction (including the upstream `(points, facets)` form),
  copy-on-write mutators (`decimate`, `harmonizeNormals`, `removeDuplicatedPoints`,
  `removeDuplicatedFacets`, `fixDegenerations`, `copy`), `Placement`, `countSegments`,
  `getSegment`, the validity flags, `Topology`/`len`, and the topology queries
  (`countComponents`, `separateComponents`, `planarSegments`, `getSelfIntersections`).
  Pinned by `contracts/python-api/mesh_class.py` on both engines.
- **`Part` geometry value classes** — done: `Point`, `LineSegment`, `Circle`,
  `ArcOfCircle` (including the three-point `(p1, p2, p3)` form), `Ellipse`,
  `ArcOfEllipse`, `BSplineCurve`, and the elementary surfaces `Plane`, `Cylinder`,
  `Sphere` (whose `toShape(u1, u2, v1, v2)` uses `makeFaceOnBand`), each with `toShape()`,
  plus `makeLine`/`makeCircle`/`makeEllipse`, the module-level `makeFace`/`makeShell`/
  `makeSolid`/`makeSweepSurface`, and a `copy()` on every geometry value. They describe
  a curve with the
  object the `curve` read answers, and the doorway's one new `makeEdge` verb builds the
  edge, so the read and the write are one shape. `Point` builds a `Vertex` through
  `makeVertex`, and a vertex reads it back as `Shape.Point`. The contract pins real
  `FreeCAD.Vector` answers, trimming, the three-point circumcircle, the surface areas,
  and the unbounded-line refusal.
- **`Part` shape surface** — done: the shared `Shape` now wraps every remaining verb
- **`Part` shape surface** — done: the shared `Shape` now wraps every remaining verb
  one-for-one — `toNurbs`, `sewShape`, `makeWires`, `connectEdgesToWires`,
  `makeOffsetShape`, `makeThickness`, `revolve`, `scale`, `mirror`,
  `globalTolerance`, `inTolerance`/`overTolerance`, `Orientation`, `discretize`,
  `splitEdge`, `outerWire`, `shellFreeEdges`, `subShapesOfType`, `isSeam`,
  `isPartner` — plus module-level `makeLoft`, `makeRuledSurface`, `makeFilledFace`,
  `makeShellFromWires`. Pinned on both engines by `part_class.py`.
- **`Part` remaining long tail**: STEP/IGES/BREP I/O (needs a filesystem the browser
  lacks), full `ElementMap` queries, and the helix/thread factories. Pull each in when a
  browser or JS workbench needs it.

### C. Cross-language gaps (JS & Wasm) — closed

- ~~**Generated JS/TS facades.**~~ Done: `tools/script_api.py` writes
  `crates/ferrocad_shell_js/src/{facade.js,facade.d.ts}` from the namespace schemas and
  `--check` gates them. Both JS hosts evaluate the script right after installing the
  kernel, so an addon writes `ferrocad.Part.makeCylinder(4, 10)` (a call answers the
  verb's `result` and a refusal throws). `ferrocad.call`/`.dispatch` remain for bundled
  clients.
- ~~**Interactive & parametric hooks.**~~ Done for JS and Wasm. A JS page owns
  manipulable elements and their commits (`manipulatorSpecs` / `applyInteraction` /
  `manipulatorProbe`, the JSON wire form a Python mod declares) and viewport tools
  (`tool` / `toolEvent` / `toolKey` / `toolCommand`, started by a `js:<name>` id). A wasm
  bundle reaches the same surface through optional `(ptr, len)` exports
  (`ferrocad_manipulator_*`, `ferrocad_tool*`, started by `wasm:<name>`), driven through
  the shared `ferrocad_shell_api::tool::JsonTool` and the declarative-handle wire form.
  A missing hook is "no provider" on both.
- ~~**Custom recompute callbacks.**~~ Done for JS and Wasm. The doorway registers
  `Part::FeaturePython` (a type whose `execute` only records a request) and drives the
  loop the Python halves run in their own `recompute()`: drain
  `Document::take_python_pending`, call the page's `onRecompute(names)` or the bundle's
  `ferrocad_on_recompute`, recompute again, and refuse after 64 passes. The runner is
  late-bound (`DocumentApi::set_pending_runner`), which is how `boot_chain` installs it
  for bundles loaded with the document.
- ~~**Mod events.**~~ Done for all four runtimes. The vocabulary is fixed in
  `ferrocad_protocol::events` — `document.edited`, `document.recomputed`,
  `selection.changed`, `transform.committed` — and every id is emitted synchronously
  after the host state is consistent (the document backend announces a selection change
  and a transform session boundary; edits and recomputes already announced). Delivery:
  `FerroCAD.subscribe` on both Pythons, `onDocumentEvent` in JS, `ferrocad_on_event` in
  a bundle. A raising handler is recorded once and stays subscribed.

What is left is demand-driven (§B) and intentional (§D).

### D. Intentional non-goals (not parity bugs)

- **No proxy over desktop native classes**: desktop keeps native `ferrocad_py`,
  `ferrocad_part_py`, and `ferrocad_mesh_py` for its superset; shared handles cross into
  desktop entry points (`shape_argument`, `Part.Shape(shared)`, `Part._mesh_binary`)
  without hiding PyO3 classes behind a reflection trampoline.
- **No `pivy`/Coin or Qt `.ui` in JS/Wasm**: declarative `overlay()` and host settings
  cards replace them for non-Python workbenches.
- **Native value math stays native**: `Vector`, `Placement`, `Rotation`, `Matrix`, and
  `Quantity` remain per-engine Rust bindings (`ferrocad_types`) rather than doorway calls.
- **Platform runtime limits**: browser RustPython has no POSIX filesystem (workbenches
  arrive as fetched packs) and cannot load CPython C-extensions (e.g. NumPy/SciPy).

### E. Known kernel hazard (not a parity gap)

- **Degenerate revolve is refused.** `Shape.revolve` over the doorway reaches
  `OcctBackend::revolve`, which samples the profile against the axis and refuses a
  profile that lies on it with `InvalidReason::DegenerateProfile` before
  `BRepPrimAPI_MakeRevol` (which `SIGSEGV`s on that input) is called. The offset-edge
  case still revolves. Filed as [`tasks/operation-failure-modelling.md`](tasks/operation-failure-modelling.md)
  **F6** / [#40](https://github.com/ferrocad/ferrocad/issues/40); the checked C++ wrapper
  for a case the sampling misses remains on the fork.

---

## 5. How parity grows (the Strangler Fig rule)

When a workbench needs a desktop-only `Part`, `Mesh`, or `Document` feature on another
runtime:

1. Move the pure Rust logic into `ferrocad_core::ops`, `ferrocad_part::geometry`, or
   `ferrocad_mesh` (never into a PyO3 crate).
2. Expose the verb on the crate's doorway and add its schema entry under
   `contracts/script-api/`.
3. Refactor the desktop PyO3 method to call that exact Rust helper (zero duplicated
   logic).
4. Expose the method on the shared Python/JS facade and pin it in
   `contracts/python-api/` across both CPython and RustPython.
