# Task — one Python API over two bindings

Status: design record, implementation open (2026-12-01). Items 1–8 and 12 of §4 landed
(the geometry doorway is complete and the shared `Part` class exists); what remains is
adoption — installing the shared classes and deleting the native ones. Design authority:
[`../../developer/architecture/python-api.md`](../../developer/architecture/python-api.md)
— read that for the current architecture, this for the decisions, the remaining work and
the measurements.

Companion to [`../record/tasks/script-api.md`](../record/tasks/script-api.md) (the
cross-runtime doorway these classes stand on),
[`../../../developer/architecture/python-bindings.md`](../../developer/architecture/python-bindings.md)
(the binding layers), [`../../../developer/architecture/host-backends.md`](../../developer/architecture/host-backends.md)
(the `ScriptHost` seam) and [`../../../developer/architecture/property-types.md`](../../developer/architecture/property-types.md)
(the property registry).

## 0. Decisions

| # | Decision | Why |
| --- | --- | --- |
| **D1** | **The bridge is twice; the contract is once.** Holding a reference, raising an exception, the GIL vs a RustPython VM are per-engine. Method existence, names, signatures, defaults, argument parsing, error text and document effects are one source. | This is the class of bug the note exists to remove. |
| **D2** | **Shared document operations live in `ferrocad_core::ops`**, re-exported as `ferrocad_doc_api::ops`. The JSON verbs and the desktop binding compose them with their own policy. | The App-only `ferrocad_py` extension must not pull the shell/graphics seam merely to share a function that needs only the core. |
| **D3** | **One typed property protocol, in `ops::value_to_property`.** A binding only marshals a Python value to generic JSON plus the `$` tags; it does not know what an array means for a property. | `obj.DisplayMode = list(...)`, `obj.Color = [rgba]` and `obj.Placement = …` were impossible when the write was text. |
| **D4** | **A shared registry handle.** The desktop document is the registry's `DocumentHandle`, and every verb takes an optional `"document"` selector. | A desktop session holds several documents; a shared class must address one that is not active. |
| **D5** | **Shared classes over the doorways.** `Document`, `DocumentObject` and `Part` are Python source over `ferrocad.call`/`dispatch` and `Part.call`, installed by both engines. Adoption is incremental; the native classes stay until the shared ones own the behaviour. | One implementation instead of two; the native typed identity and undo survive the migration. |
| **D6** | **A shape handle is a property value.** `ops::tagged_to_property` accepts `{"$": "shape", "id": N}` for a `Property::Extension`; the document stores a clone, so the handle reads back. | `obj.Shape = shape` must not smuggle a kernel type through core or JSON. |
| **D7** | **A behavioural guard.** `contracts/python-api/object_api.py` and `part_api.py` run under CPython and RustPython and must print the same `*.expected`. | A shared class one engine cannot run is a red test, not a browser report. |
| **D8** | **A signature manifest as a second gate.** `contracts/python-api-manifest.json`, generated from the doorway schema. | A behavioural script cannot catch *presence* drift. |
| **D9** | **Not one interpreter, not a second document model, not shapes as JSON.** | Each is a larger, riskier change than the drift it removes; see §6. |

## 1. The problem

FerroCAD runs Python on two interpreters:

| Host | Interpreter | Binding crate | `Part` |
| --- | --- | --- | --- |
| Desktop | CPython (PyO3) | `ferrocad_py`, `ferrocad_part_py` | full upstream API (~46k lines) |
| Browser | RustPython | `ferrocad_shell_pywasm` (`native*.rs`) | a subset (~1.3k lines) |

The **script half** is written once: `python/ferrocad_shell` and the `FreeCAD` /
`FreeCADGui` facades are shared source, and `ferrocad_python_host` answers the whole
`ScriptHost` seam once over the `PythonRuntime` trait. The **native classes** the facade
calls did not get that treatment. Two bugs lived in that gap:

- `Document.removeObject` existed in `ferrocad_py` but was never forwarded in
  `native.rs`, so deleting anything in the browser reported
  `Document object has no attribute removeObject`.
- `Part.makeCylinder` parsed `pnt`/`angle` in `ferrocad_part_py` but not in
  `native_shapes.rs`, so placing a primitive in the browser raised
  `unexpected keyword argument pnt`.

Both were fixed as bugs. This record is about making the next one harder.

## 2. The model

### 2.1 The shared registry handle

The desktop's `PyDocument.inner` is an `Arc<Mutex<Document>>` — the exact
`DocumentHandle` (`ferrocad_core::application()`) the registry stores. `newDocument` in
`ferrocad_py` obtains it from `application().new_document(...)`, not by building a
private document. A desktop document is therefore the same object the JSON doorway sees
when it is active, and the same code can serve it directly.

### 2.2 Shared document operations

`crates/ferrocad_core/src/ops.rs` holds the mutating operations as functions over
`&mut Document`, independent of the registry:

- `add_object(document, type_id, name, duplicate_labels)`
- `create(document, type_id, name, duplicate_labels, wanted)`
- `remove_object(document, name)`
- `set_property_text(document, object, property, text)`
- `recompute(document)` and `names(document, ids)`

The JSON verbs compose these with one named transaction per verb, a recompute and the
`DocumentEvent`s. The desktop binding composes the same functions with *its* policy:
`begin_transaction_if_pending`, the typed object slots and proxies. The lookup and the
removal rule are one implementation.

`ops` lives in `ferrocad_core` rather than `ferrocad_doc_api` on purpose (D2): the
App-only extension must not reach `ferrocad_shell_api` → `ferrocad_stage` →
`ferrocad_graphics`. The doorway re-exports the module, so the public path is still
`ferrocad_doc_api::ops`.

This is deliberately **not** "route the desktop's JSON through `DocApi::call`". That
would drag the desktop into the registry's *active* document, and would replace its
typed-object identity, proxies and undo/redo with the JSON model.

A few paths remain binding-specific on purpose because they carry something JSON cannot:
`Document.addObject`'s proxies and origin children, `recompute`'s Python-`execute` loop,
and the desktop's typed property setter. Their coercion is still `present`, the same
rule `ops::set_property_text` calls.

### 2.3 The typed property protocol

`ops::value_to_property(current, value)` is the **one** place a value is interpreted
against its property type: a JSON array on an `App::PropertyEnumeration` sets its
choices, the same array on an `App::PropertyFloatList` is the list, and the same array
on a colour is one RGBA value. `ops::set_property_text` is this function with a JSON
string, so the editor-text and typed routes cannot disagree.

The doorway (`set`, `declare`) and the `ferrocad_core` ops are the same code the desktop
and every addon use. A binding's only job is `Python value ↔ generic JSON`
(`native::py_to_json`), plus the tagged values JSON cannot express (`{"$": "vector"}`,
`{"$": "placement"}`, `{"$": "object"}`).

What is still per-engine is the **API**: constructor arity, method presence and typed
reads for Python-feature objects. That is what §4 removes.

### 2.4 The read half

`ops::property_to_value` is the inverse. On a host that owns the registry the RustPython
object seeds its dict with typed values — `obj.Points` is a list, `obj.Closed` a bool, a
length a `Quantity`, a link its object; a fixed-payload host keeps rendered strings. The
rules are in `ops`; the binding only rebuilds its own values from the tags.

### 2.5 Python `execute`

The one genuinely interpreter-bound piece is `proxy.execute(obj)` for a
`Part::FeaturePython`. The **policy** is core's — `recompute` returns the pass, core
records a request with `take_python_pending`, the binding serves it and purges the
object. The browser registers the plain Python-feature object types, keeps the proxy from
`addObject`, and drains the requests between passes exactly as the desktop does.
`State`/`getStatusString` read the live document, so a failed rebuild is visible.

With this the polyline — `addObject(type, name, proxy, …)` + declared
`Points`/`Closed`/`Thickness` + `proxy.execute` — runs in the browser.

### 2.6 The shared classes

`python/FreeCAD/__init__.py` defines `Document` and `DocumentObject` once, over
`ferrocad.call`, and installs them as `FreeCAD._shared`. They cover the object subset the
parameter workbench needs: `addObject`, `getObject`, `Objects`, `removeObject`,
`recompute`, `addProperty`, `PropertiesList`, `Label`, `TypeId`, `State`,
`getStatusString`, typed property reads and writes. `State` and `getStatusString` share
`ferrocad_core::present::object_state` / `object_status` with the native getters, the
payload and the shared class.

The native classes remain what the facade returns; the shared ones are adopted
incrementally, so a bug in the shared layer cannot take the desktop's typed identity or
undo with it.

The geometry doorway is the other half a shared `Part` needs: `makeBox`,
`makeCylinder`, `volume`, `boundBox`, `tessellate` and `release` live in
`ferrocad_part::geometry`, one implementation reached as `Part.call` and as the
`"part"` namespace of the router. A handle is a property value (D6). The contract is
`contracts/python-api/part_api.py`.

## 3. What landed

- the shared document operations (§2.2), the typed property protocol and `execute`
  (§2.3–2.5), the document doorway with `call`/`dispatch` and a document selector, the
  geometry doorway with the shape-handle registry, and `obj.Shape = shape` (items 1, 2,
  7);
- the geometry doorway grown well beyond the box/cylinder subset: `makeSphere`,
  `makeCone`, `makeCompound`, `makeWire`, `makeFace`, `makePolygon`, `cut`/`fuse`/
  `common`, `translate`/`rotate`/`setPlacement`/`placement`, `massProperties`/`area`/
  `centerOfMass`, `shapeType`/`isValid`/`isNull`/`surfaceType`/`surface`/`curveType`/
  `curve`, and the `faces`/`edges`/`vertexes`/`solids`/`shells`/`wires`/`outerWire`
  lists (items 3–5). Each is one
  `verb_group!` declaration, which emits both its schema entry and its dispatch arm, so
  there is no per-language code and no hand-written descriptor; `part_api.py` exercises
  them on both engines, and `makePolygon`, `surface`/`surfaceType`/`outerWire` and
  `setPlacement` were built in parallel in their own modules (`polygon.rs`, `surface.rs`,
  `placement.rs`);
- a further builder batch from existing seam methods: `makeVertex`, `makeSolid`,
  `makeShell`, `makeCompSolid`, `makeLoft`, `makeRuledSurface`, `makePipe`,
  `makeFilledFace`, `makeOffset`, `makeThickness`, `sew`, `connectEdgesToWires` and the
  `vertexPoint` read;
- a curve and whole-shape batch: `makeRevolution`, `makeBSplineEdge`,
  `makeBSplinePoles`, `copyShape`, `toNurbs`, `clean`, `refine`, `generalFuse`, and the
  `isClosed`, `getTolerance`, `isInside`, `distToShape`, `optimalBoundBox`, `slice`
  reads;
- the evaluation verbs `parameterRange`, `valueAt`, `faceValueAt` and `tangent`, plus the
  `curve` payload's ellipse/Bezier/B-spline frames, so the browser's `Shape` property
  reads (`Radius`, `Center`, `Axis`, `StartPoint`, `value`, …) come from one value;
- a transform and topology batch: `scale`, `mirror`, `isSame`, `isEqual`, `isPartner`,
  `isDegenerate`, `isSeam`, `orientation`, `reversed`, `withOrientation`,
  `subShapesOfType`, `makeWires`, `complement` and `section`;
- a faces, moments and geometry-operations batch: `makeFaceOnSurface`,
  `makeFaceOnBand`, `addWireToFace`, `makeFaces`, `makeShellFromWires` (built on the
  `surface` payload, so a face's own surface round-trips back into a face),
  `inertiaMatrix`, `principalProperties`, `staticMoments`, `globalTolerance`,
  `toleranceIn`, `toleranceOver`, `project`, `splitEdge`, `removeInternalWires`,
  `edgeDiscretize`, `edgeParameterByLength`, `shellFreeEdges`, `generalTransform` and
  `continuity`. The `"part"` namespace is now 100 verbs, every one a declaration;
- the tessellation payload (item 6): `tessellate` answers `positions`, `normals` and
  `facets` beside the counts, so a `Shape.tessellate` wrapper is a rename rather than a
  second tessellation;
- the first shared class, `FreeCAD._shared` (§2.6);
- the shared `Part` class, `python/_part_shared.py` (634 lines): `Shape`, `Surface`,
  `Curve` and the eight module functions over `Part.call`. Both engines run it and
  print the same `contracts/python-api/part_class.expected` — CPython imports the
  source from `PYTHON_DIR`, RustPython gets it embedded — so the class is proved to
  work on both interpreters. **Both install it**: `ferrocad_shell_pywasm` attaches it
  as `Part._shared` at boot (from `python/` when the host has one, from the embedded
  payload otherwise), and the desktop boot (`ferrocad_shell_python`) does the same from
  `python/`, which `python/Part.py` repeats for a host interpreter. The desktop boot
  fails rather than skips when `Part` is present and `_part_shared` is not.
- a shared shape crosses both bindings in both directions: `obj.Shape = shared_shape`
  stores the handle the class wraps (`_shared_value_to_json` reads `_handle` by duck
  typing, so the facade never imports the class), `obj.Shape` **reads** a shared `Shape`
  (`_shared_json_to_py` wraps the handle; a host with no `Part` keeps the dict, and one
  with `Part` but no `_shared` raises), and the browser's `MeshPart.meshFromShape`
  resolves a shared handle through `ferrocad_part::shape_of_handle`
  (`shared_shape_mesh.rs`).
- the shared class can draw: `Shape.mesh(binary=True)` goes through the typed
  `Part._mesh_binary`, which reuses the property's own `TessellationCache` and answers
  the same bytes as the native `Shape.mesh(binary=True)`
  (`ferrocad_part_py/tests/shared_shape_mesh.rs`). No B-Rep copy and no second mesh
  store. Both hosts have the hook: the desktop's is PyO3, the browser's is the same
  function in `native_shapes.rs` (checked against the doorway's own `tessellate` counts
  in `ferrocad_shell_pywasm/tests/shared_shape_mesh.rs`).
- one install hook: `_part_shared.install(module)` sets `module._shared` and fills any
  class name the module does not define. Today the native `Shape`/`Surface`/`Curve` are
  there and are left alone (overwriting one would make `isinstance(face.Surface,
  Part.Surface)` disagree with the native accessors' objects); when they are deleted the
  names become the shared ones with no script change. The browser never had the
  `Plane`/`Cylinder`/… subclasses, so nothing else goes with them.
- handles are owned per read: a typed read mints its own id
  (`ops::property_to_handle_value`), `Shape.__del__` calls the integer `Part._release(id)`
  on both hosts, and the `properties`/`object` payloads mint nothing
  (`shape_handle_lifecycle.rs`). `Shape.rotate` takes upstream's
  `(base, axis, angle)`, which both native classes already did.
- the class is **bidirectional in the facade's types**: `CenterOfMass`, `valueAt`,
  `tangentAt`, `distToShape`'s two points and the `Surface`/`Curve` frames answer
  `FreeCAD.Vector`, `Placement` answers `FreeCAD.Placement`, `BoundBox` and
  `optimalBoundingBox` answer `FreeCAD.BoundBox`; every vector and placement input
  accepts those objects back (`makeCylinder(base=…)`, `translate`, `rotate`, the
  `Placement` setter). `tessellate` stays lists — it is the display mesh, and wrapping
  300k points is a real cost. The facade is imported lazily and a missing one raises;
  there is no silent fallback to lists;
- the browser binding gained what the wrapping needs and the parity it lacked: `Rotation`
  takes the four-argument quaternion form and reports `Q`, and its two-argument form is
  **degrees**, matching `ferrocad_py` and upstream (it was radians, so the same script
  turned 90° on the desktop and 1.57° in the browser);
- the signature manifest (item 12), generated from the doorway schema by
  `tools/script_api.py` and checked in CI. The schema and generation are the doorway's
  design record: [`../record/tasks/script-api.md`](../record/tasks/script-api.md) D5–D6.

## 4. What remains

The two doorways exist and the shared classes are written over them. What is left is
*adoption*: handing those classes out from the facade and deleting the native copies
(states as of 2026-12-01). The cross-runtime mechanism is done and is
[`../record/tasks/script-api.md`](../record/tasks/script-api.md); the table below is the
Python surface only.

| # | Item | State | Where |
| --- | --- | --- | --- |
| 1 | Shape-handle registry (`id → ExtensionValue`) | done | `ferrocad_doc_api::handles` |
| 2 | `makeBox`, `makeCylinder`, `volume`, `boundBox`, `tessellate`, `release` | done | `ferrocad_part::geometry` |
| 3 | `makeSphere`, `makeCone`, `makeCompound`, `makePolygon`, `Wire`, `Face` | done | `ferrocad_part::geometry` |
| 4 | Shape reads: `Area`, `CenterOfMass`, `ShapeType`, `Faces`/`Edges`/`Vertexes`/`Solids`/`Shells`/`Wires`, `Surface`, `Curve`, `isValid`, `isNull` | done | same |
| 5 | Shape edits: `cut`, `fuse`, `common`, `translate`, `rotate`, `makeFillet`, `makeChamfer`, `Placement` (read **and** write) | done | same |
| 6 | The tessellation payload: `positions`/`normals`/`facets`, beside the counts | done | `ferrocad_part::geometry` |
| 7 | `obj.Shape = shape`: `{"$":"shape","id":N}` in `ops::value_to_property` for `Property::Extension`, and the reverse in `property_to_value` | done | `ferrocad_core::ops` |
| 8 | The shared `Part` class over `Part.call` — class, facade types, both-engine contract and install on both hosts | done | `python/_part_shared.py`, `ferrocad_python_payload`, `ferrocad_shell_python` |
| 9 | The facade hands out `_shared.Document`/`DocumentObject` | done (browser, `_use_shared_documents`) | `python/FreeCAD/__init__.py`, `ferrocad_shell_pywasm` |
| 10 | Gaps before adoption: `ViewObject`/`Visibility`, undo/redo, transactions, `FileName`, object identity (`obj is doc.getObject(…)`), proxies in `addObject` | done (browser): identity cache, `ViewObject` forwarding, proxies/`recompute`, undo/redo and `Meta`/`settings`; `FileName` is process state, `save`/`open` stay the shell's | `python/FreeCAD/__init__.py` |
| 11 | Delete the native `Document`/`DocumentObject`/`Part` classes | browser `Document`/`DocumentObject`/`Part` done; desktop `Part` pending | `native.rs`, `native_shapes.rs`, `ferrocad_part_py` |
| 12 | A member/signature manifest as a second gate | done | `contracts/python-api-manifest.json`, `contracts/python-api/shared-classes.json` (all three shared modules) |
| 13 | Geometry value classes over one `makeEdge` verb (`Point`, `LineSegment`, `Circle`, `ArcOfCircle` incl. the three-point form, `Ellipse`, `ArcOfEllipse`, `BSplineCurve`, `Plane`/`Cylinder`/`Sphere` surfaces, plus `makeLine`/`makeCircle`/`makeEllipse`/`makeFace`/`makeShell`/`makeSolid`/`makeSweepSurface`), a shared `Shape` wrapper for every producer/read verb (`toNurbs`, `sewShape`, `makeWires`, `makeLoft`, `revolve`, `scale`, `mirror`, tolerances, sampling), and the fused/matrix forms (`generalFuse` with its split map, `transformGeometry(matrix)`) | done | `ferrocad_part::edge`, `python/_part_shared.py` |
| 14 | `Mesh` copy-on-write mutators, `Placement`, segments, topology/component queries (`Topology`, `countComponents`, `separateComponents`, `planarSegments`, `getSelfIntersections`) and the `(points, facets)` constructor | done | `ferrocad_mesh::doorway`, `python/_mesh_shared.py` |
| 15 | Element reads: `getElement(name, silent=False)`, `shapesByName(kind)` and `getElementHistory(name)` over three doorway verbs | done; upstream's `mapShapes(generated, modified, op)`/`mapSubElement` builders and the `ElementMap` property stay open (they build a map from relation pairs), and a boolean result answers `None` history because the doorway parks the shape, not the operation | `ferrocad_part::elements`, `python/_part_shared.py` |
| 16 | Topology aggregates and whole-shape edits over existing verbs: `SubShapes` (composed coarsest first), `Compounds`/`CompSolids`, `countElement`, `transformShape`, `reverse`, `clearCache`, and `hashCode` (the one new verb, over `shape_hash`) | done | `ferrocad_part::shapes`, `python/_part_shared.py` |
| 17 | BREP text round trip: `dumps`/`loads` verbs over the kernel's existing `write_brep`/`read_brep`, and the four upstream spellings (`dumps`, `loads`, `exportBrepToString`, `importBrepFromString`) on the shared class | done; the binary form and `dumpToString` stay open | `ferrocad_geom` (`brep_string`/`from_brep_string`), `ferrocad_occt`, `python/_part_shared.py` |
| 18 | Repair family: `check` over `isValid`, `fix` over a new `GeometryBackend::fix_shape`, and copy-on-write `fixTolerance`/`limitTolerance` so a Part verb still never edits a document property | done; `isCoplanar`/`isInfinite` stay open (no backend method) | `ferrocad_part::massprops`, `python/_part_shared.py` |
| 19 | Builder/query tail: `slices`, `findSubShape`, `isInfinite`, `defeaturing`, `makeParallelProjection`, `makePerspectiveProjection`, `makeOffset2D` (the last four over new `GeometryBackend` methods, `offset_2d` backed by the bound `BRepOffsetAPI_MakeOffset`) | done; `isCoplanar`/`findPlane` wait on fork bindings (`GeomLib_IsPlanarSurface`, `gp_Ax3::IsCoplanar`), `findSubShapesWithSharedVertex` and `makeShapeFromMesh` stay open | `ferrocad_part::{shapes,geomops}`, `python/_part_shared.py` |
| 20 | Element graph reads: `childShapes` (`TopoDS_Iterator`) and `ancestorsOfType` (up-only, so an equal or finer kind answers nothing) | done | `ferrocad_part::elements`, `python/_part_shared.py` |
| 21 | Element-map sidecar: `ferrocad_geom::lineage_store` (`attach`/`get`/`forget`/`len`, keyed by `shape_hash`, `Mutex` because `Shape` is not `Sync`), the two-shape booleans recording `OpResult.history` into it, and the reads preferring it (`getElement` before the positional resolve, `getElementHistory` before the intrinsic lineage) | written but **not yet built** (no cargo run); `mapShapes`/`mapSubElement` builders, `generalFuse` history, and carrying lineage across `copy` stay open | `ferrocad_geom::lineage_store`, `ferrocad_part::{geometry,elements}` |

Items 3–6 and 13–21 are done. Item 4 reads `area`, `centerOfMass`, `shapeType`, `isValid`,
`isNull`, `surfaceType`, `surface`, `curveType`, `curve` and the `faces`/`edges`/
`vertexes`/`solids`/`shells`/`wires`/`outerWire` lists. Item 5 has `cut`/`fuse`/
`common`, `translate`/`rotate`, and `placement` read with `setPlacement` write. The
doorway records the placement beside a handle, because the kernel exposes no getter;
`setPlacement` is absolute, so a later `placement` reads what was set.

Two notes on order. **The browser can adopt before the desktop**: its native objects
already rebuild the document payload on every access, so the shared class is faster there
(§5), while the desktop's adoption must keep typed object identity for
`ferrocad_part_py`'s converters. And **a shared `Part` needs the doorway to cover what
`native_shapes.rs` covers** — items 3–6. That coverage is now in the doorway: a handle
can be built, meshed and measured, and assignment stores it.

The browser's half of item 11 is done: `native_shapes.rs` no longer defines
`Shape`/`Surface`/`Curve` or the `make*` constructors, and `install` fills those names
from `python/_part_shared.py`. The host registers the `"part"` namespace at boot (the
native constructors used to do it on the first call). `native.rs` no longer defines
`Document`/`DocumentObject` either (Phase 3 below); the remaining class deletion is the
desktop's `Part`, which waits on the typed-only methods the doorway does not carry.

The shared hierarchy is now the eight topology classes (`Vertex`, `Edge`, `Wire`,
`Face`, `Shell`, `Solid`, `CompSolid`, `Compound`) under `Shape`. A handle carries
`shapeType` from both `Part.call` (the verbs' handle table) and `property_to_value` (a
stored shape), so `_from_handle` picks the class in O(1) and `isinstance(box.Faces[0],
Part.Face)` holds on the browser. `part_class.py` pins the subtype `isinstance` and the
`Wire`/`Face`/`Compound` constructors on both engines. On the desktop those names are
still the native classes (`install` does not overwrite them); step 2 moves the desktop
onto the shared hierarchy and deletes the native one.

The desktop's **input bridge** is in: `ferrocad_part_py` now recognises a shared
`Part._shared.Shape` handle everywhere it takes a `Part.Shape`. `Part.Shape(shared)` lifts
it to the native class, the shape-taking free functions (`Part.show`, `Part.getFacets`,
`Part.makeCompound`/`makeShell`/`makeSolid`, …) resolve the handle through
`shape_argument`/`shape_sequence`/`shapes_argument`, and `obj.Shape = shared` stores the
geometry instead of leaving the property unset. The lift shares the property's display
memo, so `Shape.mesh(binary=True)` is byte-identical to `Part._mesh_binary(shared)`
(`shared_shape_input.rs`). This is the half that lets the typed-only methods run on a
shape the shared class produced.

### Document classes absorbed (2026-12-01)

The browser's `Document` and `DocumentObject` are now `FreeCAD._shared`, and
`ferrocad_shell_pywasm/src/native.rs` defines neither:

- **The facade hands out the shared classes.** `_use_shared_documents()` repoints
  `activeDocument`/`getDocument`/`listDocuments` and `FreeCAD.Document`/`DocumentObject`;
  `newDocument`/`openDocument`/`closeDocument` stay the native refusal (the shell owns
  documents). The browser boot calls it before anything reads `ActiveDocument`.
- **Identity.** One wrapper per document name and one per object name, so
  `FreeCAD.ActiveDocument is FreeCAD.getDocument(name)` and `obj is doc.getObject(name)`;
  a link reads the same wrapper. `removeObject` and a name missing from `names` drop the
  cached wrapper, so a re-created object is distinct.
- **Proxies.** `addObject(..., proxy=...)` stores the proxy on the document and
  `recompute` runs `proxy.execute(obj)` against the cached wrapper. The pending queue,
  purge/touch and dependents stay in Rust (`_recompute`); a failed rebuild answers
  `State == ['Invalid']` and `getStatusString()` carries the message. Removing an object
  drops its proxy.
- **ViewObject.** `obj.ViewObject` is the native view-state binding, owned by the shared
  object through a weak reference, so `vo.Object is obj` and `_view_style`'s
  `(document, object)` store works untouched. `box.Visibility = False` forwards on both
  read and write, and a real property of the same name wins.
- **Reads from the payload.** `UndoCount`/`RedoCount`/`drawableObjects` come from the
  doorway's `document` row; `getTypeOfProperty`/`getTypeIdOfProperty`/
  `getEnumerationsOfProperty`/`ExpressionEngine` from the `object` row. A fixed-payload
  host answers `document`/`names`/`object`/`properties`/`get` from its payload and keeps
  refusing writes, so `_shared` has no snapshot path of its own.
- **DAG helpers.** `obj.InList`/`obj.OutList` come from the doorway's `links` verb (the
  core dependency edges, so a `Link`, `LinkList`, `LinkSub` or an expression counts) and
  resolve through the identity cache, so `obj.InList[0] is holder`. `touch(prop=None)` and
  `purgeTouched()` are write verbs; `touch("")` marks without scheduling a rebuild, as on
  the desktop.
- **Meta/settings** stay the native process store behind `_meta_get`/`_meta_set`/
  `_document_settings`. **Transactions are real**: `openTransaction` books the core
  transaction, each write joins it (no per-verb commit), and `commitTransaction` yields
  one undo step; `abortTransaction` reverts it. Events are buffered until commit, so an
  aborted edit is never announced. `undo`/`redo` and `UndoNames`/`RedoNames` are exposed
  as well (the shell's `App_Undo`/`App_Redo` read them). The grouping controls are
  non-writes, so a read-only host accepts them and refuses the edit instead.
- **Performance** (release, 2026-12-01): `doc.Objects` 11.3 µs, `doc.getObject` 9.9 µs,
  `obj.F` 18.2 µs, `write obj.F` 36.7 µs — against ≈ 650–730 µs for the native payload
  rebuild. `doc.UndoCount` is 11.0 µs: the `document` verb grew `objects: false` (the
  same idea as `object`'s `properties: false`), so a history read takes the header alone
  instead of rendering every property row (it was 188 µs).

What remains is the desktop's native `Part` (the typed-only superset) and the desktop's
native `Document`, which the facade still hands out on CPython.

### How far from one implementation

Measured 2026-12-01.

| Layer | Implementations | Where |
| --- | --- | --- |
| Verb behaviour | **1** — 102 `part` + 13 `mesh` + 10 `doc`, one `verb_group!` each | `ferrocad_part`, `ferrocad_mesh`, `ferrocad_doc_api` |
| Schema | 1, generated | `contracts/script-api/*.json`, freshness test per crate |
| Signature manifest | 1, generated index + every shared module's members | `contracts/python-api-manifest.json`, `contracts/python-api/shared-classes.json` |
| JS facade | 1, generated and installed by both JS hosts | `crates/ferrocad_shell_js/src/facade.js` |
| Write policy | 1 | `namespace::is_write` |
| Python `Part` | **1 native + 1 shared hierarchy** — the browser's native classes are deleted; desktop 129 methods / 4,912 lines; the shared `Shape` + 8 topology subclasses (~820 lines) with facade types, installed by both engines | `ferrocad_part_py/src/lib.rs`, `python/_part_shared.py` |
| Python `Mesh` | **1 shared + 1 native** — the shared `Mesh`/`MeshPart` (~220 lines) runs on both engines and is the browser's whole surface; the desktop keeps its native `Mesh.Mesh` and calls the same `ferrocad_mesh` weld | `python/_mesh_shared.py`, `ferrocad_mesh_py/src/lib.rs` |
| Python `Document`/`DocumentObject` | **1 shared on the browser** — `_use_shared_documents` hands out `FreeCAD._shared`; the desktop still hands out `ferrocad_py`'s native pair | `FreeCAD._shared`, `ferrocad_shell_pywasm` |

What the doorway already covers:

- **Browser `Part.Shape`: 43 of 43 methods.** Twenty-six match a verb by name; the other
  seventeen are payload reads: `Radius`/`Center`/`Axis`/`Location`/`TypeId` from
  `surface` and `curve`, `Points`/`Facets`/`countPoints`/`countFacets` from `tessellate`,
  `StartPoint`/`EndPoint` from `curve`, `isSolid` from `shapeType`, and
  `value`/`ParameterRange` from the evaluation verbs. The browser class can therefore move
  to shared Python with **no new verb**.
- **Desktop `Part.Shape`: 129 methods**, of which 50 are verb-shaped. The rest is the
  declared superset that stays typed (`exportBrep`, `ElementMap`, `mesh`, `makeFillet`,
  `makeChamfer`, the element-map family, the fixed/limit tolerance mutators, …).
- The seam is nearly spent — 100 of `GeometryBackend`'s 114 methods are named by the
  part crate; what is left is binary (`stlBytes`), element-map bookkeeping and in-place
  tolerance mutation. `fillet_variable` joined it for the strangler's first absorption:
  `makeFillet`/`makeChamfer` now live in `ferrocad_part::geometry` (`fillet`, `chamfer`,
  `fillet_variable`, `edge_references`) behind the `"part"` verbs, `_part_shared` exposes
  them, and `ferrocad_part_py`'s native `Shape.makeFillet`/`Shape.makeChamfer` call the
  same Rust helpers — one implementation, both engines, no proxy.

So the distance is one deletion, not more surface, and the order is chosen:

1. **Browser done** (item 11, first half): `native_shapes.rs`'s `Shape`/`Surface`/`Curve`
   and the `make*` constructors are deleted. `obj.Shape = shape` stores a shared shape's
   handle (`part_class.py`, both engines), `obj.Shape` reads one back as a `Shape`,
   `MeshPart.meshFromShape(Shape=…)` resolves a shared handle (`shared_shape_mesh.rs`),
   `install` fills the class and constructor names, `Part._mesh_binary` gives the shared
   class the same typed mesh hook as the desktop, and the boot registers the namespace.
2. **Desktop later**: `ferrocad_part_py` keeps typed methods with no verb behind them
   (`ElementMap`, `exportBrep`, …) and `Shape.mesh(binary=True)` returns bytes; deleting
   its native `Shape` waits until those interoperate with a shared handle.
3. The facade hands out `_shared.Document` (item 9) and the adoption gaps close (item 10).

### Phasing

1. ~~**Shape registry + a minimal geometry doorway** (`makeBox`/`makeCylinder`/`volume`/
   `boundBox`/`tessellate`) and a conformance test that the same calls answer identically
   from both engines.~~ Done — `contracts/python-api/part_api.py`.
2. ~~**Move the `Part` subset the browser ships** into `python/Part/`.~~ Started, as
   `python/_part_shared.py` (634 lines, `contracts/python-api/part_class.py`): the
   doorway covers the browser's whole `Shape` surface (items 3–7), and the class runs on
   both engines today. It is named `_part_shared` rather than `python/Part/` because
   `Part` is a builtin module in both hosts, so a package would never be imported;
   installing the module as `Part._shared` is done, and the browser's native classes are
   gone. The desktop's fuller `ferrocad_part_py` keeps its extra methods; the shared class
   is the single source for the overlap.
3. **Move `Document`/`DocumentObject`** onto the existing document doorway. *(Done for
the browser: `_use_shared_documents` hands out `FreeCAD._shared`, and `native.rs`'s
classes are deleted. The desktop keeps its native pair.)* The gaps in item
   10 came first: a game script reads `Visibility` and saves, and a parameter script
   checks `obj is doc.getObject(name)`. The typed object identity and the slot observer
   model are re-expressed in Python over the event sink, not re-implemented in Rust.
4. **Delete the duplicated native classes** once the shared ones own the behaviour; the
   per-engine crates keep only the bridge and the typed hooks.

## 5. Costs, risks and measurements

- **JSON round-trips on shape properties.** Acceptable for human-speed script work, but a
  real cost on a hot path; the typed hooks exist to avoid it where it is measured.
- **Object identity.** `obj is doc.getObject("Box")` and `shape.Placement.Base.x = …`
  must keep working. Python-side caching over ids can preserve identity; live views need
  a setter path (or a documented value-only cut, as `native_shapes` already states).
- **The desktop API is a superset.** Option 3 must not force the desktop down to the
  browser's subset; the shared class owns the *common* subset and the desktop adds the
  rest.
- **Handle lifetime.** A shape handle lives in `ferrocad_doc_api::handles` until released.
  A typed read mints a handle of its **own** (`ops::property_to_handle_value`), so
  `Shape.__del__` can release the id it holds without invalidating the document's value
  or another wrapper over it; `Part._release(id)` is the integer hook it calls, captured
  as a default argument so interpreter teardown cannot fail on cleared globals. Nothing
  else mints: the `properties`/`object` payloads are display text
  (`shape_handle_lifecycle.rs`). The registry still has no eviction beyond that, so a
  script that keeps thousands of shapes alive grows it.
- **Per-test binaries.** Every `tests/*.rs` is its own binary and carried full DWARF for
  OCCT and RustPython (~670–990 MB each, enough to fill the disk during a test run).
  `[profile.dev] debug = "line-tables-only"`, with `debug = 0` for `rustpython-vm`,
  `rustpython-stdlib` and `opencascade-sys`, keeps `file:line` backtraces and shrinks
  each one.
- **Migration size.** A multi-release change, not a bug fix. Each phase must keep the
  desktop's typed behaviour and the browser's boot green.

### The display path

The memo that keeps a large document's display cheap already sits where a handle can
reach it: `ShapeProperty` owns an `Arc<ferrocad_geom::TessellationCache>`, its
`clone_box` shares that `Arc` with every clone, and `shapes::id_of` matches a stored
clone by the shape's identity. So the handle, the document property and the native
wrapper are one cache: `obj.Shape = box` copies a handle, not B-Rep, and reading it back
does not re-mesh.

A shared `Part.Shape` holds only the handle, so it cannot call `Shape.mesh`. The typed
bypass is `Part._mesh_binary(shape, deflection, angular)`: it resolves the handle to the
property, meshes through that same cache, and answers the packed `PyBytes` arrays —
byte-for-byte what `Shape.mesh(binary=True)` answers for the same deflection
(`ferrocad_part_py/tests/shared_shape_mesh.rs`). `_part_shared.Shape.mesh(binary=True)`
uses it, and raises on a host without it rather than silently answering a different
shape.

The doorway's `tessellate` verb stays the text path: fine for counts and small meshes,
and what the browser answers when no typed hook exists.

### Mesh absorbed (2026-12-01)

`Mesh` and `MeshPart` followed `Part` through the same doorway, and the browser's last
`pyclass` (`PyMesh`) is gone:

- **One handle table, two tags.** `ExtensionData::tag()`/`meta()` generalize the handle
  envelope: a shape is `{"$": "shape", "id": N, "shapeType": …}`, a mesh
  `{"$": "mesh", "id": N}`. `value_to_property` checks both the wire tag and the stored
  payload's `type_name`, so a mesh on a `Part::PropertyPartShape` (or the reverse) is a
  refusal, not a silent retag.
- **The `"mesh"` namespace.** `ferrocad_mesh::doorway` serves `empty`, `fromFacets`,
  `fromTessellation`, `fromSegmentedTessellation` and the read verbs, parks results in
  `ferrocad_doc_api::handles`, and describes itself as `contracts/script-api/mesh.json`.
  `ferrocad_mesh` gained a `ferrocad_doc_api` edge and stays OCCT-free and Part-free;
  `MeshPart.meshFromShape` tessellates a Python shape and asks the doorway to weld it.
- **One weld.** `Mesh::from_tessellation(points, facets)` is the shared seam: the
  doorway's `fromTessellation` verb and the desktop's native `MeshPart.meshFromShape`
  both call it, so the two engines record identical points and facets (8 points,
  12 facets, 2200 mm², 6000 mm³ for the 10×20×30 box).
- **The shared class runs on both.** `python/_mesh_shared.py` is installed as
  `Mesh._shared` by the desktop boot and the browser bootstrap. The desktop keeps its
  native `Mesh.Mesh` (install fills only names the module does not define) and gains
  `Mesh.call`/`_release` so the shared class is usable there too. `FreeCAD._shared`
  dispatches a handle by tag (`register_value_wrapper`) instead of knowing `"shape"`,
  so `obj.Mesh` reads wrap and `obj.Mesh = mesh` stores a handle.
- **Gate.** `contracts/python-api/mesh_class.py` runs on both engines with one expected
  output: construction, queries, `MeshPart.meshFromShape(Part.makeBox(...))`, the
  document round-trip, mismatched-handle refusals, and the `__del__`/`_release`
  lifecycle. The browser's `native_shapes.rs` has no `pyclass` left.

### Surface: the subset, measured

The browser is a subset of the desktop, and the geometry overlap is the shared doorway,
not a second API. As of 2026-12-01:

| Surface | Size |
| --- | --- |
| Browser `native*.rs` (document, GUI, stage, UI, Coin, shapes) | ~10,000 lines, 594 bindings |
| Browser geometry `native_shapes.rs` | 1,344 lines, 64 bindings |
| Shared doorway | 102 `part` + 10 `doc` verbs |
| Desktop `ferrocad_part_py` | ~28,600 lines |

The numbers are the point: the browser's geometry side is about the size of the shared
subset replacing it, while the desktop's Part module is where the upstream-shaped
breadth lives. Growing the doorway moves *coverage* of the common subset; it does not
turn the browser into a port of upstream's API.

Measured on 2026-11-30 (Linux, release build; the absolute numbers belong to the machine,
the ratios are the point):

```sh
cargo test --release -p ferrocad_doc_api --test cost -- --ignored --nocapture
cargo test --release -p ferrocad_shell_pywasm --test cost -- --ignored --nocapture
```

**The doorway** (Rust, one `App::FeatureTest`, which carries 38 properties):

| `call` | result | cost |
| --- | --- | --- |
| `get` | one typed value | 2 µs |
| `names` | 50 names, no rows | 2 µs |
| `object`, `properties: false` | the header (159 B) | 3–5 µs |
| `object` | the row with rows (4.3 KB) | 73–85 µs |
| `properties` | the 38 rows | 65–78 µs |
| `document` | one object | 74 µs |
| `document` | 50 objects | 4.0 ms |

**The shared classes against the native facade** (µs per operation):

| operation | CPython native | CPython shared | RustPython native | RustPython shared |
| --- | --- | --- | --- | --- |
| read a property | 0.85 | 6.8 | 0.4 | 9.1 |
| write a property | 1.1 | 16 | 647 | 20 |
| `Label` | 0.17 | 8.7 | 0.4 | 9.8 |
| `doc.Objects`, 1 object | 0.30 | 5.2 | 734 | 6.7 |
| `doc.Objects`, 50 objects | 0.30 | 50 | — | 90 |

Read that table as two different stories. On the desktop the shared class is a
*script-speed* API: 7–16 µs per property, which is fine for a command that touches tens
of properties and wrong for a per-frame path. In the browser the shared class is
**faster than the native facade** for `Objects` and for writes, because the browser's
native classes rebuild the document's row payload on each access (734 µs for one object;
647 µs for one write), while the doorway edits the core directly. That is the direction
the migration wants: the shared class is not a tax on the browser, it is a way out of the
snapshot.

Two fields cost almost nothing: `state`/`status` add 39 B to a 4.3 KB row (0.9%).

The measurements paid for themselves. `json!` runs `serde_json::to_value` on every
interpolated expression, so a response payload was being built twice and then copied
again into the envelope; `properties` built a whole object row and cloned its rows out;
`Objects`/`getObject` fetched every row to read names; `Label`/`State` fetched rows they
never look at; and the Python side serialized each request to text and parsed each
response back. Fixing those took `document` from 183 to 74 µs, `properties` from 168 to
65 µs, `object` from 146 to 73 µs, 50-object `Objects` from 7.0 ms to 0.05 ms, and a
browser property read from 30 µs to 9 µs.

What remains is the wrapper itself: 5–7 µs of attribute dispatch, request building and
value conversion in Python. That is the price of one class on two interpreters, paid once
instead of written twice, and it is the floor until the typed hooks replace the per-call
marshalling for the paths that are measured.

## 6. Non-goals

- **One interpreter.** Running RustPython on the desktop, or CPython-in-wasm in the
  browser, would remove the double bridge entirely, but it drags the C-ABI/OCCT work in
  [`kernel-state-sharing.md`](../record/tasks/kernel-state-sharing.md) with it and is far
  riskier than the drift it removes.
- **A second document model.** `ferrocad_doc_api` stays the one document API; the
  geometry doorway carries shapes beside it, not a competing document path.
- **Shapes as JSON.** A `TopoDS_Shape` is not a value; the doorway passes a handle and
  the registry keeps the geometry. Serialising BREP into the request would be slower and
  is not planned.
- **Full upstream API parity in the browser.** The browser runs the shared subset; the
  desktop is the superset. The doorway is flatter than upstream's class hierarchy, and
  coverage grows for the shipped mods and workflows rather than by porting the ~46k-line
  Part API. “Parity” here means the shared subset matches the desktop's common
  behaviour, never that either matches all of upstream. See “Scope and parity” in the
  architecture page.
