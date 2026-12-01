# The runtime-parity round — 2026-12-01

Status: round record (written 2026-12-01). This holds the closed detail and the
measurement for the cross-runtime API round. The living status is
[`../backend-parity-status.md`](../backend-parity-status.md); the design notes are
[`../../developer/architecture/script-api.md`](../../developer/architecture/script-api.md),
[`python-api.md`](../../developer/architecture/python-api.md) and
[`host-backends.md`](../../developer/architecture/host-backends.md).

## What closed

The round finished the architectural alignment and the shared surface:

- **Structural Python gaps.** Macro-level transactions, the DAG/object helpers
  (`InList`/`OutList`/`touch`/`purgeTouched`), the `UndoCount` cost, and the presence
  manifest now live in `ferrocad_doc_api` / `FreeCAD._shared` and are pinned by
  `object_api.py` on both engines.
- **Cross-language gaps.** The generated JS/TS facade, the interactive hooks
  (manipulators, viewport tools), the scripted recompute loop, and mod events on all
  four runtimes.
- **The demand-driven Part/Mesh surface.** The geometry value classes, a `Shape`
  wrapper for every producer/read verb, the mesh mutators and topology queries, the
  elementary surface constructors, and the module-level topology/sweep factories.
  `part_class.py` and `mesh_class.py` pin the numbers on CPython and RustPython.

## Measurements at close

Tree `ea347bd` plus the naming fix and surface additions of this round. The gates were
re-run, not inferred.

| Measure | Value |
| --- | --- |
| Doorway verbs | **doc 18, part 103, mesh 30** (151 total, one schema each) |
| Shared surface | `Part._shared` **23 classes / 19 functions / 131 members**; `Mesh._shared` **2 / 1 / 32**; `FreeCAD` **3 / 9 / 73** |
| Shared `Part.Shape` | **73 members**, **51 of the 107 upstream `Part::Shape` names (47.7%)** |
| Shared `Mesh.Mesh` | **30 members**, **26 of the 28 native names** (missing only `read`/`write`, the filesystem formats) |
| Desktop Part audit | **254 / 408 methods (62.3%)** in 21 classes; **42 / 50 functions**, **60 / 96 classes**, **45 / 80 object types** (upstream `33adf61`) |
| Cross-engine contracts | `object_api`, `part_api`, `part_class`, `mesh_class` — green on CPython **and** RustPython |
| Test counts (passed) | `ferrocad_occt` 84, `ferrocad_mesh` 74, `ferrocad_part` 89, `ferrocad_doc_api` 28, `ferrocad_shell_pywasm` 103, `ferrocad_part_py` 387, `ferrocad_mesh_py` 14 |
| Gates | `python_payload`, `script_api`, `api_docs`, `build_book`, `userdocs`, `mods_pack`, `wasm_audit`, `cargo xtask editions --check` (14 editions) — all current |

The counts are surface sizes, not a quality score: the shared `Part.Shape` deliberately
does not carry the desktop's filesystem I/O, `ElementMap`, or the in-place mutation
family, which is why 51/107 is the honest number rather than a near-100% claim.

## The structural gaps that closed (moved from the status doc)

1. **Macro-level transactions in `ferrocad_doc_api`.** `openTransaction` books the core
   transaction, write verbs join it (no per-verb commit), and `commitTransaction`
   releases one undo step; `abortTransaction` reverts it. Events are buffered until
   commit so an aborted edit is never announced. `undo`/`redo` and
   `UndoNames`/`RedoNames` are exposed too (the shell's `App_Undo`/`App_Redo` need
   them). A verb that fails inside a group leaves the group open for the caller's error
   path; the grouping controls are non-writes, so a read-only host refuses the *edit*,
   not the group. `object_api.py` pins grouping + undo/redo on both engines;
   `doc_api/tests/transactions.rs` covers the doorway.
2. **DAG & object helpers.** `links` answers `obj.InList`/`obj.OutList` from the core
   dependency edges (links and expressions both count), and `touch` / `purgeTouched`
   are write verbs (`touch("")` marks without scheduling a rebuild, as on the desktop).
   `ActiveObject` stays host selection state (`None` in the doorway), and a fixed
   payload cannot answer `links` (no dependency graph).
3. **`UndoCount` / `RedoCount` cost.** Done in `77c55f8`: the `document` verb takes
   `objects: false`, so a history read answers the header alone (11.0 µs, was 188 µs).
4. **Presence manifest scope.** `shared-classes.json` (schema 2) covers every shared
   module, not only `_part_shared` — `Part._shared`, `Mesh._shared`, and `FreeCAD`'s
   `_SharedObject`/`_SharedDocument` (plus `ParameterGrp` and the facade's own
   functions). A member renamed or removed in any of them fails
   `tools/script_api.py --check` even when no behavioural contract exercises it, and the
   tool refuses a source whose declared `extra` class has vanished from the module.

## The cross-language gaps that closed (moved from the status doc)

- **Generated JS/TS facades.** `tools/script_api.py` writes
  `crates/ferrocad_shell_js/src/{facade.js,facade.d.ts}` from the namespace schemas and
  `--check` gates them. Both JS hosts evaluate the script right after installing the
  kernel, so an addon writes `ferrocad.Part.makeCylinder(4, 10)` (a call answers the
  verb's `result` and a refusal throws). `ferrocad.call`/`.dispatch` remain for bundled
  clients.
- **Interactive & parametric hooks.** A JS page owns manipulable elements and their
  commits (`manipulatorSpecs` / `applyInteraction` / `manipulatorProbe`, the JSON wire
  form a Python mod declares) and viewport tools (`tool` / `toolEvent` / `toolKey` /
  `toolCommand`, started by a `js:<name>` id). A wasm bundle reaches the same surface
  through optional `(ptr, len)` exports (`ferrocad_manipulator_*`, `ferrocad_tool*`,
  started by `wasm:<name>`), driven through the shared
  `ferrocad_shell_api::tool::JsonTool` and the declarative-handle wire form. A missing
  hook is "no provider" on both.
- **Custom recompute callbacks.** The doorway registers `Part::FeaturePython` (a type
  whose `execute` only records a request) and drives the loop the Python halves run in
  their own `recompute()`: drain `Document::take_python_pending`, call the page's
  `onRecompute(names)` or the bundle's `ferrocad_on_recompute`, recompute again, and
  refuse after 64 passes. The runner is late-bound (`DocumentApi::set_pending_runner`),
  which is how `boot_chain` installs it for bundles loaded with the document.
- **Mod events.** The vocabulary is fixed in `ferrocad_protocol::events` —
  `document.edited`, `document.recomputed`, `selection.changed`,
  `transform.committed` — and every id is emitted synchronously after the host state is
  consistent (the document backend announces a selection change and a transform session
  boundary; edits and recomputes already announced). Delivery: `FerroCAD.subscribe` on
  both Pythons, `onDocumentEvent` in JS, `ferrocad_on_event` in a bundle. A raising
  handler is recorded once and stays subscribed.

## Browser cost (measured 2026-12-01, release)

Adopting `FreeCAD._shared` dropped `doc.Objects` from ~734 µs to **11.3 µs**,
`doc.getObject` to **9.9 µs**, property reads to **18.2 µs**, and property writes from
~647 µs to **36.7 µs**.

## What remains

Only the demand-driven surface in
[`../backend-parity-status.md`](../backend-parity-status.md) §B (Part STEP/IGES/BREP
I/O, `ElementMap`, helix/thread; Mesh file I/O and boolean/editing support), the
intentional non-goals (§D), and the kernel hazard (§E, F6 / #40).
