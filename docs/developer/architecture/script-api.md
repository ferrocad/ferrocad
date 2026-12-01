# The script API: one doorway, four runtimes

This page describes the script architecture. The decisions behind it and the
alternatives considered are in the design record:
[`script-api.md`](../../project/record/tasks/script-api.md).

Companion to [`python-api.md`](python-api.md) (the Python surface and its shared
classes), [`host-backends.md`](host-backends.md) (the hosts and the `ScriptHost` seam),
[`python-bindings.md`](python-bindings.md) (the binding layers) and
[`../architecture.md`](../architecture.md) (the crate map).

## 1. The model

Four runtimes cross one boundary:

| Runtime | Bridge crate | Values | Entry points |
| --- | --- | --- | --- |
| CPython | `ferrocad_py` | `Bound<'_, PyAny>` | `ferrocad.call` / `dispatch`, `Part.call` |
| RustPython | `ferrocad_shell_pywasm` | `PyObjectRef` | the same |
| Browser JS | `ferrocad_shell_js`, `ferrocad_shell_web` | `JsValue` | `ferrocad.call`, `ferrocad.dispatch`, and the generated `ferrocad.doc` / `.Part` / `.Mesh` facade |
| Wasm addon | `ferrocad_shell_wasm` | JSON bytes | `DocumentApi`, wrapped read-only |

```text
Layer 4  Language facades
         python/FreeCAD                    shared source, both Pythons
         python/Part                       shared source, both Pythons
         facade.js in ferrocad_shell_js    generated from the schema, both JS hosts
Layer 3  Runtime bridges (per engine)
         ferrocad_py | shell_pywasm | shell_js | shell_wasm
         one job: interpreter value  <->  the protocol value, plus the typed hooks
Layer 2  The doorway (ferrocad_doc_api)
         document verbs, namespace router, handle table, coercion policy, schema
Layer 1  Domain
         ferrocad_core      (document, properties, transactions, recompute)
         ferrocad_part      (a namespace: geometry verbs, shape payload)
```

Two invariants make the layers hold:

1. **Core names no kernel and no runtime.** It stores `ExtensionValue` opaquely, and its
   `ops` functions are typed Rust over `&mut Document` — no `serde_json::Value`, no
   process-wide handle table. It does not know what a shape is.
2. **Exactly one place translates.** The doorway turns interpreter values into the
   protocol and back; the bridges never interpret a verb. The JSON `$`-tag coercion and
   the handle registry live in the doorway (`ferrocad_doc_api::value`/`::handles`), not
   in core.

## 2. The doorway

`ferrocad_doc_api` serves the document and routes everything else. A request names its
namespace:

```text
{"call": "document"}                            -> the document verbs ("doc")
{"namespace": "part", "call": "makeBox", ...}   -> ferrocad_part::geometry
```

- Without a `namespace`, a request means `"doc"`.
- A module registers its own namespace at startup (`ferrocad_part::register` registers
  `"part"`); the doorway never depends on it. An unknown namespace is refused with the
  known names in the message.
- The envelope, the version and the refusal shape are the doorway's, not the
  namespace's. A namespace answers a value or an error and announces no document
  events; a verb that edits the document belongs to `"doc"`.
- A handler declares its verbs and whether each writes. `namespace::is_write` answers
  for both namespaces, and the browser's read-only guard asks it. Geometry verbs are
  declared non-writing: they park a handle, they do not touch a document.
- `Part.call(request)` is the geometry alias: it forces `"namespace": "part"` and goes
  through the same `DocApi`, so it cannot reach a document verb on a host that guards
  those.

The document verbs are `document`, `names`, `object`, `properties`, `get`, `create`,
`set`, `declare`, `delete` and `recompute`, each with an optional `document` selector.
The geometry verbs build (`makeBox`, `makeCylinder`, `makeSphere`, `makeCone`,
`makeCompound`, `makeWire`, `makeFace`, `makeFaces`, `makeFaceOnSurface`,
`makeFaceOnBand`, `makeShellFromWires`, `addWireToFace`, `makePolygon`, `makeVertex`,
`makeSolid`, `makeShell`, `makeCompSolid`, `makeLoft`, `makeRuledSurface`,
`makePipe`, `makeFilledFace`, `makeRevolution`, `makeBSplineEdge`,
`makeBSplinePoles`), combine (`cut`, `fuse`, `common`, `generalFuse`, `section`),
move (`translate`, `rotate`, `scale`, `mirror`, `generalTransform`, `setPlacement`,
`placement`), edit (`makeOffset`, `makeThickness`, `sew`, `connectEdgesToWires`,
`clean`, `refine`, `toNurbs`, `copyShape`, `reversed`, `withOrientation`,
`complement`, `makeWires`, `removeInternalWires`, `splitEdge`), project (`project`),
measure (`volume`, `massProperties`, `area`, `centerOfMass`, `shapeType`, `isValid`,
`isNull`, `isClosed`, `isSame`, `isEqual`, `isPartner`, `isDegenerate`, `isSeam`,
`orientation`, `getTolerance`, `globalTolerance`, `toleranceIn`, `toleranceOver`,
`inertiaMatrix`, `principalProperties`, `staticMoments`, `isInside`, `distToShape`,
`surfaceType`, `surface`, `curveType`, `curve`, `vertexPoint`, `boundBox`,
`optimalBoundBox`, `slice`, `tessellate`, `continuity`), evaluate (`parameterRange`,
`valueAt`, `faceValueAt`, `tangent`, `edgeDiscretize`, `edgeParameterByLength`),
enumerate (`faces`, `edges`, `vertexes`, `solids`, `shells`, `wires`, `outerWire`,
`subShapesOfType`) and release (`release`).

One verb takes a **surface** argument: `makeFaceOnSurface` and `makeFaceOnBand` accept
the object `surface` answered (`{"type": "plane", ...}`), so a script round-trips a
face's own surface back into a new face without a second value type.

## 3. Values and handles

The wire is `serde_json::Value` plus tag conventions; there is no second value type
between the bridge and the verb.

- `DocumentApi::dispatch` takes and returns a value; `call` is the same request as text.
  The text form has a value default so a host holding a trait object gets both, and
  `DocApi` overrides `dispatch` to skip the re-encode.
- Tagged values JSON cannot express travel as `{"$": "vector"}`, `{"$": "placement"}`,
  `{"$": "object"}` and `{"$": "quantity"}`. `ops::value_to_property` interprets them
  against the target property type.
- A kernel shape cannot travel as a value. `make*` parks it in `ferrocad_doc_api::handles`
  and answers `{"$": "shape", "id": N, "shapeType": "Solid"}`; `volume`, `boundBox`,
  `tessellate` and `release` take that handle back. A handle is also a property value:
  `obj.Shape = shape` stores the payload, and the stored clone reads the same id back.
  The tag and its metadata come from the payload itself (`ExtensionData::tag()` and
  `meta()`), so the doorway never names a workbench: a mesh parks as
  `{"$": "mesh", "id": N}` through the same table, and assignment refuses a handle whose
  tag or payload type is not the property's. `shapeType` is the kernel's own kind
  (`Solid`, `Face`, `Wire`, …). It lets a language facade wrap a handle in the right
  topology class (`Part.Face`) with no second doorway call per sub-shape. A stored
  property that is a shape carries it from both `Part.call` and `property_to_value`.
- `tessellate` answers the display mesh, not a count of it: `positions`, `normals` and
  `facets` (three indices per triangle) ride beside `triangles`, `edges` and `points`.
  It is the same mesh the viewport draws, and the arrays are what a `Shape.tessellate`
  wrapper hands back.

The JS kernel carries the `JsValue <-> serde_json::Value` converter next to the
interpreter type: booleans before numbers, strings before arrays, arrays before plain
objects, and an integral number becomes a JSON integer so a handle's `id` still satisfies
the Rust side's `u64`. A value JSON cannot carry is refused in the envelope rather than
thrown.

## 4. The protocol leaf

`ferrocad_protocol` is the vocabulary both the doorway and every host share: the
`DocumentApi` trait, `PROTOCOL_VERSION`, `DocumentEvent` and `DocumentEventSink`. It
depends on `serde_json` and nothing else in the workspace. `ferrocad_shell_api`
re-exports it, so `ferrocad_shell_api::{DocumentApi, DocumentEvent, document_api, events}`
are the host-facing paths.

The dependency direction is what keeps the doorway thin: `ferrocad_doc_api` reaches the
leaf directly instead of the seam, so it does not pull the stage, the Inventor scene
graph or the geometry seam to implement a trait.

## 5. The schema and generated facades

Each namespace describes itself as data next to its implementation:
`ferrocad_doc_api::schema::doc()`, `ferrocad_part::schema::part()` and
`ferrocad_mesh::schema::mesh()`. The descriptor types (`NamespaceSpec`, `VerbSpec`,
`ArgSpec`, `Kind`) live in the doorway, because it is the one crate both the document
and a module can name; a module builds its own description with them.

- `cargo run -p <crate> --example schema > contracts/script-api/<ns>.json` dumps a
  namespace. A test in each crate fails when the dump is stale, and another fails when
  the schema and the dispatch/handler name different verbs.
- `tools/script_api.py` reads the dumps and writes `contracts/python-api-manifest.json`,
  a small **index** of the namespaces and their dumps. It does not embed the schemas, so
  it changes only when a namespace is added. CI runs its `--check` beside
  `api_docs.py --check`.
- The same run writes `contracts/python-api/shared-classes.json`, the members and
  signatures every shared Python module declares: the `Part._shared` surface
  (`python/_part_shared.py`), the `Mesh._shared` surface (`python/_mesh_shared.py`), and
  the `FreeCAD` facade's shared classes (`_SharedObject`, `_SharedDocument`, plus
  `ParameterGrp` and the facade's functions). Both engines consume those one sources, and
  the *presence* gate catches a removed or renamed member a behavioural script may not
  exercise. The `Mesh` surface is covered by both gates: this one for presence and
  `contracts/python-api/mesh_class.py` for behaviour. It is parsed with `ast`, not
  imported, so the tool needs no host interpreter; a source whose declared extra class
  has disappeared is a refusal, not a quietly smaller manifest.
- The same run writes the JS language facade, `ferrocad_shell_js/src/facade.js` and its
  `facade.d.ts`, from those schemas: `ferrocad.doc`, `.Part` and `.Mesh`, one function
  per verb with the schema's argument names, optionality and kinds. It is **committed**
  and evaluated by both JS hosts right after they install the kernel — `WebPage` in the
  browser, `EnginePage` over QuickJS — so an addon writes `ferrocad.Part.makeCylinder(4,
  10)` with no hand-written wrapper and no import resolver. A call goes over `dispatch`
  when the page has the value form and over `call` + JSON when it has only the text form;
  a refusal throws the host's message and a call answers the verb's `result`, the same
  contract `Part.call` has in Python. `--check` gates the file, so a verb cannot reach
  the schema without reaching JS. The file lives in the host crate because that crate
  evaluates it and is published, so the `include_str!` stays inside the package.

**How it grows.** A verb is one declaration. The macros live in `ferrocad_doc_api`:
`verb_group!` for a value namespace and `verb_group_events!` for one that announces
document events. Each declares a verb's name, arguments and handler once and emits both
its schema entry and its dispatch arm.

- `"part"` is fourteen value groups (`primitives`, `constructors`, `curves`, `solids`,
  `booleans`, `transforms`, `reads`, `evaluate`, `shapes`, `faces`, `geomops`,
  `massprops`, `elements`, `handles`); `schema::part()` concatenates their `SPECS` and
  `geometry::dispatch` asks their `handle`.
- `"doc"` is one event group (`doc_groups`); `schema::doc()` uses its `SPECS` and
  `dispatch_doc` asks its `handle`, which carries the verb's `DocumentEvent`s. It also
  carries the transaction controls (`openTransaction`/`commitTransaction`/
  `abortTransaction`) and `undo`/`redo`: the controls group writes into one core
  transaction and buffer the group's events until commit, so an aborted edit is never
  announced.
- `"mesh"` is one plain table (`ferrocad_mesh::doorway`): thirteen verbs over
  `{"$": "mesh"}` handles, no document writes, described by `schema::mesh()`.

`Geometry::verbs()` and the part refusal derive from the part schema, and the doc refusal
derives from the doc schema, so a verb's name and write flag live once. Adding a verb is
one entry in a group; adding a group is one module plus one line in the schema and the
dispatcher.

The committed schema is the per-namespace dump under `contracts/script-api/`. The
manifest is an index of those dumps, and the JS facade is generated from them too, so
all three language surfaces are outputs of the one description.

A schema describes signatures, not behaviour: the verbs stay behind the doorway, so a
generated facade cannot drift from the implementation — only from the schema, which is
what the checks cover.

## 6. The four runtimes

- **CPython** (`ferrocad_py`) holds the doorway trait object and the typed hooks. The
  Python classes are shared source over the doorway (`python-api.md`).
- **RustPython** (`ferrocad_shell_pywasm`) holds the same doorway, marshals `PyObjectRef`
  and installs the shared Python classes. It is the browser's interpreter. Its native
  `Part` classes and constructors are deleted: the binding keeps only the typed hooks a
  shared class cannot express (`Part.call`/`dispatch`, `_mesh_binary`, `_release`,
  `show`) and `_part_shared.install` fills `Shape`/`Surface`/`Curve` and the `make*`
  names. The environment registers the `"part"` namespace at boot, because nothing calls
  a native shape constructor lazily any more.
- **Browser JS** (`ferrocad_shell_js`, `ferrocad_shell_web`) installs
  `window.ferrocad.call` and `.dispatch`, plus the overlay, view and dialog requests, and
  then evaluates the generated facade onto the same object (`ferrocad.doc`, `.Part`,
  `.Mesh`). An addon uses the facade, and the facade uses `dispatch` when the page has it
  and falls back to `call`; a host that installs only the text form answers `call`. The
  raw request forms stay supported for bundled or generated clients.
- **A JS page can own a manipulator.** Three optional hooks on the page object —
  `manipulatorSpecs`, `applyInteraction` and `manipulatorProbe` — take and answer the same
  JSON a Python mod's do (`ferrocad_shell_core::workbench::manipulators`): the shell
  validates a JS handle with the code it validates a Python one with, and the commit's
  edit is applied by the page through the doorway. A page without them hands the commit
  back to the document half, exactly as a Python half without an interaction contract
  does.
- **A JS page can own a viewport tool.** A `js:<name>` tool id resolves through the same
  `ScriptHost::tool` bridge the Python half uses, and four more page hooks describe the
  session: `tool(name)` declares it (`picksWorkplane`, the initial strip status),
  `toolEvent` receives each pointer event (device position, button, hit point/normal/part,
  and the resolved snap) and answers the transient visuals, the strip and `completed`,
  `toolKey` takes editing keys, and `toolCommand` runs `cancel`/`finish`. The wire is
  turned into the stage's `ShapeItem`/`ToolStatus` in `ferrocad_shell_js::tool`, so the
  page never sees them. The page commits its own work through the doorway in
  `toolCommand("finish")` — or in `toolEvent` when it completes itself — which is the same
  shape a Python `Draft` tool has, so the shell's refresh path is unchanged. A command
  starts one by answering a JSON outcome (`{"tool": "js:<name>"}`); `runCommand` may
  answer the original boolean or that outcome, so no shipped workbench changes.
- **A JS page can own a feature's rebuild.** `DocApi::with_script_recompute` registers
  `Part::FeaturePython`/`Part::Part2DObjectPython` (the types whose `execute` only records
  a request, exactly as the Python halves register them) and installs a runner. On a
  script's own `recompute` the doorway then loops: drain the queue
  (`Document::take_python_pending`), call the page's `onRecompute(names)` with no lock
  held, recompute again if it asked for another pass, and refuse after 64 rounds — the
  same queue and bound the Python halves run inside their own `recompute()`. A page
  without `onRecompute` leaves its features parked, which is the plain doorway's answer.
- **Wasm addons** (`ferrocad_shell_wasm`) reach a `DocumentApi` through the imported
  `ferrocad.call`; a read-only bundle is the same object with `is_write` refused before
  the request reaches the document. A bundle may also own the interactive surface through
  optional exports — manipulator declaration and commit, a viewport tool, and
  `ferrocad_on_recompute` — which the host drives through the same
  `ferrocad_shell_api::tool` wire and the same scripted-recompute loop the JS page uses.
  A missing export is "no provider", and a `wasm:<name>` id starts a bundle's tool.

## 7. Boundaries

- **`ops` lives in `ferrocad_core`.** It is the typed mutation layer both engines call,
  with no JSON in it. The `$`-tag coercion above it lives in `ferrocad_doc_api::value`,
  and a JSON string write delegates to core's `set_property_text`, so the two routes
  cannot drift.
- **The handle table lives in the doorway** (`ferrocad_doc_api::handles`), with opaque
  `ExtensionValue` entries. Core stores a shape without naming the kernel; it does not
  need a process-wide table of them.
- **`payload` lives in the doorway.** It is the protocol's response; `ferrocad_shell_doc`
  is a host backend that depends on the stage.
- **No typed `ApiValue`.** The wire is JSON plus tags; a parallel value type would add a
  conversion layer before anything needs it.
