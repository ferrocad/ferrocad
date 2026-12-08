# Backend parity status: scripting runtimes and API surface

Status: reference (measured 2026-12-02). Companion to
[`../developer/architecture.md`](../developer/architecture.md),
[`../developer/architecture/host-backends.md`](../developer/architecture/host-backends.md),
[`../developer/architecture/python-api.md`](../developer/architecture/python-api.md), and
[`../developer/architecture/script-api.md`](../developer/architecture/script-api.md).

This page is the **current** status. The closed detail (the structural and
cross-language gaps that landed) and the round measurement are archived in
[`record/2026-12-01-runtime-parity-round.md`](record/2026-12-01-runtime-parity-round.md).

FerroCAD does **not** have full feature parity across its four scripting runtimes, and
does not target parity on legacy desktop-only surfaces (such as Coin/`pivy`). What it
has **architectural alignment and single-contract parity on the shared spine**: one
domain model, one doorway, one shared Python/JS facade per concept, and cross-engine
contracts that fail CI when they drift. The **CPython↔RustPython shared spine is
complete** (see §5A): every upstream `Part::Shape` name except the deliberately
postponed `mapShapes`, every native `Mesh.Mesh` name, and the shared `FreeCAD`
document/view surface. What remains is the desktop's *extra* methods on concrete
geometry classes (the Strangler Fig long tail) and intentional runtime limits.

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

## 2. The measurement (2026-12-02)

Set against the tree after the B-spline-state and datum/offset object-type round;
every number was re-run, not inferred.

| Measure | Value |
| --- | --- |
| Doorway verbs | **doc 18, part 169, mesh 34** (221 total, one schema each) |
| Shared modules | `Part._shared` **24 classes / 20 functions / 272 members**; `Mesh._shared` **2 / 1 / 34**; `FreeCAD` **3 / 9 / 73** |
| Shared `Part.Shape` | **131 members**, **105 of the 107 upstream `Part::Shape` names (98.1%)** |
| Shared `Mesh.Mesh` | **33 members**, **all 28 native names** (including `read`/`write`) |
| Desktop Part audit | **273 / 408 methods (66.9%)** in 21 classes; **42 / 50 functions**, **60 / 96 classes**, **68 / 80 object types** (upstream `33adf61`) |
| Cross-engine contracts | `object_api`, `part_api`, `part_class`, `mesh_class` — green on CPython **and** RustPython |
| Test counts (passed) | `ferrocad_occt` 85, `ferrocad_mesh` 74, `ferrocad_part` 170, `ferrocad_doc_api` 31, `ferrocad_shell_pywasm` 103, `ferrocad_part_py` 374, `ferrocad_mesh_py` 14 |
| Gates | `python_payload`, `script_api`, `api_docs`, `build_book`, `userdocs`, `mods_pack`, `wasm_audit`, `cargo xtask editions --check` (14 editions) — all current |

The `Part.Shape` figure includes the aggregates, whole-shape edits, the BREP text
round trip, the repair family and the builder/query tail of the last rounds:
`SubShapes`, `Compounds`, `CompSolids`, `countElement`, `transformShape`, `reverse`,
`clearCache`, `hashCode` (over the backend's `shape_hash`), `dumps`/`loads`/
`exportBrepToString`/`importBrepFromString`, `check`/`fix`/`fixTolerance`/
`limitTolerance`, and `slices`/`findSubShape`/`isInfinite`/`defeaturing`/
`makeParallelProjection`/`makePerspectiveProjection`/`makeOffset2D`, plus
`childShapes`/`ancestorsOfType` (the latter walking up only, as upstream does);
the fork-backed `dumpToString`, the binary BREP pair and the STEP/IGES byte
verbs are in there too. Only `mapShapes` (deliberately deferred: it *defines*
element names) and Coin's `writeInventor` remain of the 107 names.

These are **surface sizes, not a quality score**. The shared `Part.Shape` deliberately
does not carry the desktop's filesystem I/O, `ElementMap`, or the in-place mutation
family, which is why the upstream-name figure is not a near-100% claim on every
class.

---

## 3. Capability matrix

| Capability | CPython (Desktop) | RustPython (Browser / `pywasm`) | JS (`WebPage` / QuickJS) | Wasm Addons |
| --- | --- | --- | --- | --- |
| **Document & typed properties** | Native `ferrocad_py`; shares `core::ops` & `present` | `FreeCAD._shared` over `ferrocad.dispatch` (identity cache, typed values, tagged handles) | `ferrocad.doc.*` (generated facade; `.call`/`.dispatch` still available) | Raw `ferrocad.call` JSON verbs (write-gated by manifest) |
| **Document lifecycle** | `newDocument`, `openDocument`, `closeDocument`, `save`/`saveAs`, `FileName` | Host-owned (`new`/`open`/`close` refused); `Meta`/`settings` via native hooks | Host-owned | Host-owned |
| **Undo / transactions** | Grouped `openTransaction` / `commitTransaction` / `abortTransaction`; `undo`/`redo`; undo names | Grouped `openTransaction` / `commitTransaction` / `abortTransaction` over the same core stack; `undo`/`redo`; one undo step per group | 1 undo step per write | 1 undo step per write |
| **DAG & object helpers** | `InList`, `OutList`, `touch`, `purgeTouched`, `ActiveObject` | `InList`/`OutList` (`links`), `touch()`/`purgeTouched()`; `ActiveObject` is host selection state (`None`) | Not exposed | Not exposed |
| **Custom recompute (`FeaturePython`)** | Full (`proxy.execute(obj)`) | Full (`proxy.execute(obj)` via `_recompute` hook) | `onRecompute(names)` between doorway passes (`Part::FeaturePython` is a registered script feature; bounded at 64, like the Python halves) | `ferrocad_on_recompute(names)` in the same loop |
| **`Part` geometry** | Full ~46k-line superset (~182 members: curves, surfaces, loft, STEP/BREP I/O, `ElementMap`) | `_part_shared`: primitives, booleans, transforms, 8 topology subclasses, B-Rep explorer, `makeFillet`/`makeChamfer`, `Part.show`, the geometry value classes (`Point`, `LineSegment`, `Circle`, `ArcOfCircle` incl. the three-point form, `Ellipse`, `ArcOfEllipse`, `BSplineCurve`, `Plane`, `Cylinder`, `Sphere`) with `toShape()`, module-level `makeFace`/`makeShell`/`makeSolid`/`makeSweepSurface`, and a `Shape` wrapper for every producer/read verb (`toNurbs`, `sewShape`, `makeWires`, `makeLoft`, `revolve`, `scale`, `mirror`, `generalFuse`/`multiFuse`, `transformGeometry`/`transformed`, `removeInternalWires`, tolerances, sampling) plus the element reads (`getElement`, `shapesByName`, `getElementHistory`; the last answers `None` on a boolean result because the doorway parks the shape, not its operation history) | `ferrocad.Part.*` (generated: every `part` verb, handles as `{$:"shape",id}`) | Same doorway; no Wasm `Part` SDK yet |
| **Fast display tessellation** | `Shape.mesh(binary=True)` + `Part._mesh_binary` (memoised `TessellationCache`) | Same `Part._mesh_binary` over `TessellationCache` | `stageMeshes` / `overlay()` JSON | `stage_meshes` JSON |
| **`Mesh` & `MeshPart`** | Full mutable `Mesh` (`decimate`, `harmonizeNormals`, segments, I/O) + `MeshPart` | `_mesh_shared`: construction (incl. `(points, facets)`), queries, copy-on-write mutators (`decimate`, `harmonizeNormals`, dedup, `fixDegenerations`), `Placement`, segments, validity flags, `Topology`/`len`, topology/component queries (`countComponents`, `getSeparateComponents`, `getPlanarSegments`, `getSelfIntersections`), `obj.Mesh` handles, `MeshPart.meshFromShape` (shared weld) | `ferrocad.Mesh.*` (generated: every `mesh` verb); `MeshPart.meshFromShape` is the shared Python helper | Same doorway |
| **View state (`ViewObject`)** | Native `ViewObject` + `python/FreeCAD/_view_style.py` | Native `PyViewObject` owned by `_shared` via weakref + property forwarding (`box.Visibility = False`) + `_view_style.py` | Not exposed as object API | Not exposed |
| **Viewport `Tool`s & snapping** | Full (`ferrocad_stage_py` + `FreeCADGui.Snapper`) | Full (`native_stage.rs` + shared `draft.py` + `RemoteTool`) | Page tool hooks (`tool`/`toolEvent`/`toolKey`/`toolCommand` behind a `js:<name>` id); snapping is the shell's | Bundle tool exports (`ferrocad_tool*` behind a `wasm:<name>` id), through the same shared JSON tool |
| **Manipulator commits (`apply_interaction`)** | Full via `FerroCAD.register_interaction_provider` | Full via same shared `FerroCAD` hooks | `manipulatorSpecs` / `applyInteraction` / `manipulatorProbe` on the page object, the same JSON wire form a Python mod declares | `ferrocad_manipulator_specs` / `ferrocad_apply_interaction` / `ferrocad_manipulator_probe` (same wire form) |
| **Commands, dialogs, providers, `Settings/*`** | Full shared `FreeCADGui` / `FerroCADGui` | Full shared `FreeCADGui` / `FerroCADGui` | Commands, dialogs, view requests, providers (`HostChain` merged) | Commands only; no provider/grid hooks |
| **Qt `.ui` forms** | Full (`ferrocad_ui_py` over `ferrocad_ui::state`) | Full (`native_ui.rs` over same `ferrocad_ui::state`) | Not supported | Not supported |
| **Coin (`pivy`) scenes** | Full (`ferrocad_inventor_py`) | Subset (`native_coin.rs`: shipped Coin/WGSL mods + `ViewObject.RootNode`; no `SoType.fromName`, camera/events) | Not supported (uses declarative `overlay()`) | Not supported |
| **Event subscriptions (`mod-events`)** | `FerroCAD.subscribe` / `FerroCAD.events` for all four ids | same shared `FerroCAD` registry | `onDocumentEvent(id, payload)` for all four ids | `ferrocad_on_event` for all four ids |

---

## 4. What is one implementation (guaranteed parity)

These layers cannot drift across runtimes without failing CI:

- **Pure domain invariants (`ferrocad_core`)**: document graph, typed `ops`, `present`
  (editor-text formatting and coercion), `drawable`/`effective_color`/`origin`,
  `object_state`/`object_status`, and transport-neutral `ExtensionData::tag`/`meta`.
- **Universal value & handle doorway (`ferrocad_doc_api`)**: `DocApi::handle`,
  `value_to_property`/`property_to_handle_value`, the type-checked `HandleId` registry
  (per-read fresh handles so `__del__`/`_release` cannot alias a stored property;
  mismatched `shape`/`mesh` handle assignments fail with a type error), the transaction
  scope, and the DAG/touch reads (`links`, `touch`, `purgeTouched`).
- **Shared geometry helpers**: `ferrocad_part::geometry` (`makeFillet`/`makeChamfer`,
  primitives, booleans, transforms, tessellation) and `ferrocad_mesh::{doorway,
  Mesh::from_tessellation}` are called by both the doorways and the desktop PyO3 crates.
- **`Part::Feature` `Shape`/`Placement` mirror (`ferrocad_part::sync_shape_and_placement`)**:
  a `Placement` write re-bakes the stored `Shape`, and a `Shape` write adopts (or, for a
  Python feature, bakes) the transform. Every object type calls it from its own
  `on_property_changed` — `Part::Feature` with `keep_placement = false`, the
  `*FeaturePython` types with `true` — so the CPython desktop and the RustPython browser
  apply one rule. It used to live in the CPython PyO3 wrapper alone, which is why the
  browser's move gizmo moved the datum but left the body behind.
- **Shared Python host & facades**: `ferrocad_python_host::PythonHost<R>` (all 35
  `ScriptHost` methods), `python/ferrocad_shell`, `python/FreeCAD`, `python/FreeCADGui`,
  `python/FerroCAD`, `python/_part_shared.py`, `python/_mesh_shared.py`, and
  `ferrocad_ui::state`.
- **Attachment engine (`ferrocad_part::attach`)**: the pure-Rust `Part.AttachEngine`
  logic and the `Part::FeaturePython`/`Part2DObjectPython` types now live in
  `ferrocad_part`; `ferrocad_part_py` keeps only the PyO3 extension registration and
  the trampolines. A future browser host reuses the same engine instead of a second
  implementation. The shared `AttachEngine` class and the seven read-only catalogue
  verbs (`attachEngines`, `attachModeInfo`, `attachRefTypeInfo`,
  `attachRefTypeOfShape`, `attachedPlacement`, `suggestAttachmentModes`,
  `attachmentParameters`) landed on top of it, and the writable/object-level
  surface followed: `writeParametersToFeature`, `obj.positionBySupport()`,
  `obj.changeAttacherType()` and `obj.Attacher` (one transaction per write, so
  the attachment state is one undo step). `changeAttacherType` matches upstream on
  both engines: only `AttacherType` changes, `MapMode` keeps its value, and the
  native trampoline now writes through `Document::set_property` like the shared
  class instead of resetting the mode with a raw write. `MapMode` is one
  enumeration over upstream's global `eMapModeStrings` list rather than a
  per-engine subset, so a mode survives an engine switch exactly as it does
  upstream.
- **The generated JS facade**: `crates/ferrocad_shell_js/src/facade.js` (plus
  `facade.d.ts`), one function per schema verb, installed by both JS hosts after the
  kernel; `tools/script_api.py --check` fails when a verb reaches
  `contracts/script-api/*.json` without reaching it.
- **Cross-engine CI contracts**:
  - `contracts/python-api/object_api.py` (document doorway + `call`/`dispatch` equivalence)
  - `contracts/python-api/part_api.py` and `part_class.py` (`Part` verbs, 8 topology
    subclasses, `makeFillet`/`makeChamfer`, value classes and surfaces, `Vector`/
    `Placement`/`BoundBox` wrapping)
  - `contracts/python-api/mesh_class.py` (`Mesh` queries, topology components/segments,
    the STL/BMS byte round-trip, `MeshPart.meshFromShape` parity, `obj.Mesh` round-trip,
    mismatched handle refusals, `__del__`/`_release`)
  - `contracts/script-api/*.json` + `tools/script_api.py --check` (schema and manifest
    gates)
  - `contracts/python-api/shared-classes.json` (presence gate: the members and
    signatures `Part._shared`, `Mesh._shared` and `FreeCAD`'s shared classes declare)

Measured browser impact of adopting `FreeCAD._shared` (release, 2026-12-01):
`doc.Objects` **11.3 µs** (from ~734 µs), `doc.getObject` **9.9 µs**, property reads
**18.2 µs**, property writes **36.7 µs** (from ~647 µs).

---

## 5. Remaining gaps

### A. Structural Python gaps — closed

Macro-level transactions, the DAG/object helpers, the `UndoCount` cost and the
presence-manifest scope all landed and are pinned by `object_api.py` on both engines.
The shared `Part.Shape`/`Mesh.Mesh` surfaces are now complete as well: `proximity`
was the last missing `Part.Shape` name, and mesh `write`/`read` closed `Mesh`.
The closed detail is in
[`record/2026-12-01-runtime-parity-round.md`](record/2026-12-01-runtime-parity-round.md#the-structural-gaps-that-closed-moved-from-the-status-doc).

### B. Demand-driven surface area (Strangler Fig backlog)

- **`Mesh`** — done for the shared surface: construction (including `(points, facets)`),
  copy-on-write mutators (`decimate`, `harmonizeNormals`, dedup, `fixDegenerations`,
  `copy`), `Placement`, segments, validity flags, `Topology`/`len`, and the
  topology/component queries (`countComponents`, `getSeparateComponents`,
  `getPlanarSegments`, `getSelfIntersections`). Pinned by `mesh_class.py` on both
  engines. `write`/`read` (STL and FreeCAD `.bms`) are shared too: the shared class
  does the file I/O over the `dumpsStl`/`loadsStl` and `dumpsBms`/`loadsBms` byte
  verbs, so a host without a filesystem can still round-trip. Mesh boolean/editing is
  not implemented on either engine, so it is a shared backlog item rather than a
  CPython↔RustPython gap.
- **`Part` geometry value classes** — done: `Point`, `LineSegment`, `Circle`,
  `ArcOfCircle` (including the three-point `(p1, p2, p3)` form), `Ellipse`,
  `ArcOfEllipse`, `BSplineCurve`, and the elementary surfaces `Plane`, `Cylinder`,
  `Sphere` (whose `toShape(u1, u2, v1, v2)` uses `makeFaceOnBand`), each with
  `toShape()`, plus `makeLine`/`makeCircle`/`makeEllipse`, the module-level
  `makeFace`/`makeShell`/`makeSolid`/`makeSweepSurface`, and a `copy()` on every
  geometry value. The contract pins real `FreeCAD.Vector` answers, trimming, the
  three-point circumcircle, the surface areas, and the unbounded-line refusal.
- **`Part` shape surface** — done for the producers and reads the doorway serves:
  `toNurbs`, `sewShape`, `makeWires`, `connectEdgesToWires`, `makeOffsetShape`,
  `makeThickness`, `revolve`, `extrude` (a vector prism, face → solid or wire →
  face/shell), `scale`, `mirror`, `globalTolerance`,
  `inTolerance`/`overTolerance`, `StaticMoments`/`MatrixOfInertia`/
  `PrincipalProperties`, `Edge.Degenerated`/`Edge.getParameterByLength` and the
  two-argument `Face.valueAt`, `Orientation`, `discretize`, `splitEdge`, `outerWire`,
  `shellFreeEdges`, `subShapesOfType`, `isSeam`, `isPartner` — plus module-level
  `makeHelix`/`makeLongHelix`, `makeThread`, `makeLoft`, `makeRuledSurface`,
  `makeFilledFace`, `makeShellFromWires`. `Face(surface, wires)` builds on a standalone
  surface (`makeFaceOnSurface`), the
  `Part::FaceMakerUnified` maker reaches `makeFaces`, and `Face.addWire` attaches a
  boundary in place (`addWireToFace`). The fused and matrix forms are there too: `generalFuse(shapes, fuzzy_value)` answers
  `(fused, splits)` with the backend's per-input images (the doorway's `general_fuse`
  also returns the `images` split map); `multiFuse(tools, glue=False, tol=0.0)` is the
  many-input union; and `transformGeometry(matrix[, copy])`/`transformed(matrix)` read a
  `FreeCAD.Matrix` (`A11`…`A44`, or `.A`, or a flat 16-sequence) and apply the affine
  transform. `removeInternalWires(minimalArea)` mutates in place and answers the
  kernel's verdict, matching upstream's binding. The element reads landed as well:
  `getElement(name, silent=False)` resolves a positional name, `shapesByName(kind)`
  enumerates one kind as `{name: shape}`, and `getElementHistory(name)` answers
  upstream's `(tag, original, [intermediates])`. The topology aggregates and
  whole-shape edits landed last: `SubShapes` (the per-kind reads composed coarsest
  first), `Compounds`/`CompSolids`, `countElement(kind)` for all eight kinds,
  `transformShape(matrix[, copy, checkScale])` (in place unless `copy`, answering the
  shape), and `translate`/`rotate` accumulate into the placement
  (`P_new = loc · P_old`), as upstream's `TopoShape::translate`/`rotate` do (the geometry
  stays baked, so a later query needs no extra transform), `reverse()` (in place, answering `None`; `Volume` is signed from the
  orientation, as upstream's `BRepGProp` mass is), `clearCache()` and `hashCode(upper)`
  over the backend's `shape_hash` — the bound is accepted and ignored, as upstream's
  binding does. The BREP text round trip is there too: `dumps()`/`exportBrepToString()`
  answer the same OCCT text, and `loads(text)`/`importBrepFromString(text)` replace a
  shape in place from it (a text the kernel cannot read raises and leaves the shape
  alone). That is what lets a script persist and restore geometry on a host with no
  filesystem, which is the browser's normal case. Whole-shape edits sit on the same
  copy-on-write rule: `removeShape(shapes)` and `replaceShape([(old, new), …])` follow
  upstream's sequence forms (a single shape is accepted too), wrap the backend's
  `BRepTools_ReShape` pass, and answer a fresh shape, so the shared class never
  mutates a handle another reader holds.
  The repair family is there too:
  `check(runBopCheck=False)` raises `ValueError` on an invalid shape and answers
  `None` otherwise (its `runBopCheck` is accepted and ignored — `isValid` does not
  run the BOP check); `fix(working_precision, minimum_precision=0.0,
  maximum_precision=0.0)` answers whether the repaired shape is valid;
  `fixTolerance(value, ShapeType="Shape")` and `limitTolerance(tmin, tmax=0.0,
  ShapeType="Shape")` bound or force tolerances. The two setters are **copy-on-write**
  over the doorway: the kernel mutates tolerances inside the shared TShape, so the
  verb copies first and parks the copy, and the shared class replaces its own handle.
  The visible difference from upstream is deliberate — upstream would change every
  handle to that shape, including a document property, which a `writes: false` Part
  verb must not do (the crate's `no_geometry_verb_writes_the_document` test pins it).
  The builder/query tail landed last: `slices(direction, distances)` composes one
  `slice` per distance into a compound; `findSubShape(shape)` answers upstream's
  `(kind, 1-based index)` from the named element reads; `isInfinite()` reads the
  bounds; `defeaturing(faces)` adds a `GeometryBackend::defeature` over the existing
  helper; and `makeParallelProjection(tool, direction)` /
  `makePerspectiveProjection(tool, focus)` / `makeOffset2D(offset, join=0, fill=False,
  openResult=False, intersection=False)` add a `project_shape`/`offset_2d` pair, the
  later over the bound `BRepOffsetAPI_MakeOffset` (all three join modes, `fill`,
  `openResult` and the compound `intersection` switch). The last two element reads
  are there as well: `childShapes()` is one topology level down (`TopoDS_Iterator`,
  with upstream's `cumOri`/`cumLoc` flags accepted and ignored), and
  `ancestorsOfType(element, kind)` walks **up only** — the backend's `ancestors`
  also walks down for continuity work, so the verb filters the direction and an
  equal or finer kind answers nothing, as upstream does.
  The local differential reads landed next: `Edge.curvatureAt`,
  `Edge.centerOfCurvatureAt`, `Edge.derivative1At`–`derivative3At`, and
  `Face.normalAt`/`Face.curvatureAt`/`Face.derivative1At`/`Face.derivative2At`,
  over new `GeometryBackend` methods (`edge_curvature_at`, `edge_derivative_at`,
  `face_normal_at`, `face_curvature_at`, `face_derivative_at`). No fork release was
  needed: the OCCT calls already lived on `OcctBackend`, only the trait/verb/shared
  class were missing.
  The second calculus wave added the topology reads `Edge.firstVertex`/`lastVertex`,
  `Face.curveOnSurface`/`getUVNodes`/`isPartOfDomain`/`validate`, and the surface
  reads `Surface.bounds`/`parameter`/`curvature`/`normal` (the last one without the
  face-orientation flip). The periodicity reads
  (`isUPeriodic`/`isVPeriodic`/`UPeriod`/`VPeriod`) are wired through the published
  0.4.3 `Geom_Surface` getters as one `surfacePeriodicity` verb: the face-backed
  shared `Surface` and the desktop `GeomSurface` read the kernel's answer, and the
  standalone `Plane`/`Cylinder`/`Sphere` derive the same values from their kind.
  (`UPeriod`/`VPeriod` throw on a non-periodic direction in OCCT, so the bridge
  reads them only when the flag is set and answers `0.0` otherwise, as the desktop
  classes always did.)
  B-spline editing is now shared end to end. `BsplineEdit` + `bspline_edit` on
  `GeometryBackend` sit over the 0.4.2 `Geom_BSplineCurve` mutators, and the shared
  `Part.BSplineCurve` holds the whole control-point description — degree, poles,
  weights, distinct knots, multiplicities and the periodic flag — as one value the
  three verbs `bsplineCurveState`/`bsplineCurveEdit`/`bsplineCurveToShape`
  normalise, edit and build. Every read answers from that value, `interpolate()`
  reads its state back off the edge the kernel built (so the class edits the curve
  it produced), and `increaseDegree`, `increaseMultiplicity` (one knot or a range),
  `incrementMultiplicity`, `insertKnots`, `setKnot`, `setPole` and `setWeight` run
  through the one edit seam. Because the state travels as JSON rather than a
  handle, the browser edits with no handle registry. The remaining four names are
  wired too: `segment` restricts the curve in place, `removeKnot` answers
  upstream's boolean (a kernel refusal answers the unchanged state, so the class
  reports `False` rather than raising), and `setPeriodic`/`setNotPeriodic` convert
  through one `setPeriodicity` edit. The shared `Part.BSplineCurve` is therefore
  complete.
  Six simple object types landed beside `Part::Box` in `ferrocad_part`:
  `Part::Vertex`, `Part::Line`, `Part::Circle`, `Part::Ellipse`, `Part::Polygon`
  and `Part::Plane`, each a parametric rebuild over the existing shape verbs. The
  five derived wrappers followed (`Part::Refine`, `Part::Reverse`, `Part::Scale`,
  `Part::Section`, `Part::Compound2`), then the I/O and extra geometry types
  (`Part::ImportBrep`, `Part::ImportStep`, `Part::ImportIges`, `Part::CurveNet`,
  `Part::Ellipsoid`, `Part::Face`). The attachment-driven datums followed —
  `Part::DatumLine`, `Part::DatumPoint` and `Part::LocalCoordinateSystem`, each an
  `App::Line`/`App::Point`/`App::LocalCoordinateSystem` carrying the attach property
  set and the matching `AttachEngineLine`/`AttachEnginePoint`/`AttachEngine3D` — and
  then the four link-driven wrappers `Part::Offset`, `Part::Offset2D`,
  `Part::Thickness` and `Part::Loft` over `makeOffset`, `makeOffset2D`,
  `makeThickness` and `makeLoft`. The desktop audit's object-type coverage is now
  **68 / 80**; most of the remaining names are extension/abstract/template names
  that belong on an audit allowlist rather than `addObject` registrations.
  The structural tail landed next: `getChildShapes(type, avoid)` filters a kind
  by an avoided ancestor (`MapShapes` + `findAncestor`), `nullify()` swaps the
  handle for a null shape, and `findPlane(tol)`/`isCoplanar(other, tol)` answer the
  plane a boundary or face lies in (the desktop class's derivation: a planar
  face's outer wire, else the first two non-parallel edge tangents, with every
  vertex checked against the plane). `makeShapeFromMesh(points, facets,
  tolerance, sew)` builds one triangular face per facet and optionally sews, and
  `findSubShapesWithSharedVertex(shape, …)` answers the sub-shapes of the probe's
  kind whose vertex set matches it (the desktop class's kernel). File I/O is
  shared where the host allows it: `exportBrep`/`importBrep` and `exportStl`
  write/read through Python's own `open()`, `exportStl` over the `dumpsStl` byte
  verb, and module-level `Part.read` dispatches on `.brp`/`.brep`, `.stp`/`.step`
  and `.igs`/`.iges` — a host without a filesystem raises a clear `OSError` and
  points at the string/byte form. `mapSubElement` is a documented no-op returning
  `self`.
  The fork-backed tail is wired through the published `ferrocad_occt_cxx` 0.4.2:
  `dumpToString` (`BRepTools::Dump`), `exportBinary`/`importBinary` (the `BinTools`
  byte pair), `exportStep`/`exportIges` (memory-stream writers/readers),
  `makeEvolved` (`BRepOffsetAPI_MakeEvolved`) and the six `Geom_BSplineCurve`
  editing mutators. The byte formats travel as base64
  The byte formats travel as base64
  through the doorway (`dumpsBinary`/`loadsBinary`, `dumpsStep`/`loadsStep`,
  `dumpsIges`/`loadsIges`), so the shared class does the file I/O and the browser
  can still use the byte verbs. `reflectLines` (`HLRAppli_ReflectLines`, `TKHLR`)
  and IGES export (`TKDEIGES`) now work on both engines: `ferrocad_occt_cxx` 0.4.6
  links `TKHLR` and `TKDEIGES` into the wasm kernel, so the backend serves them over
  the guest. IGES **import** (`loadsIges`, `from_iges_bytes`) stays desktop-only:
  OCCT's `IGESSelect_WorkLibrary` implements `ReadFile` but not `ReadStream`, so a
  filesystem-less browser cannot read IGES from memory.
  Still missing from the shared class: upstream's `mapShapes(generated, modified,
  op)` (it *defines* element names and the naming design is unsettled, so a silent
  no-op would hand out wrong names) and Coin's `writeInventor` (a non-goal).
  **The shared spine is otherwise complete**: every other upstream `Part::Shape`
  name and every native `Mesh.Mesh` name is on both engines.
  (Upstream exposes no `ElementMap` Python property — only the `noElementMap` flags
  on the boolean verbs — so the map is reachable solely through the builders above.)
- **Operation history across the doorway** — the two-shape booleans now record their
  element map in `ferrocad_geom::lineage_store`, a sidecar keyed by the shape's
  `shape_hash`. Lineage is deliberately **not** a field on `Shape`: the topological
  naming design is unsettled, so that one module decides where the map lives
  (`attach`/`get`/`forget`/`len`) and a later solution can replace it without touching
  producers or the doorway. `Shape` is `Send` but not `Sync`, which is why the table is
  a `Mutex` rather than a `RwLock`.
  The reads now prefer that map: `getElement` resolves a recorded name before the
  kernel's positional order (which is exactly what a stable name must not depend on),
  and `getElementHistory` answers from the recorded producers, falling back to the
  intrinsic lineage for a primitive, which is what it carried before.
  Still open, recorded rather than faked: upstream's `mapShapes(generated, modified,
  op)` / `mapSubElement` — which *build* a map from relation pairs — are not
  implemented; `generalFuse` returns no history from the backend, so it records none;
  and the sidecar does not evict, so a shape copied into a new TShape gets a new key and
  lineage does not follow `copy` (carrying it across a copy belongs to the naming
  design, not to the store).
- **`Part` remaining long tail**: full `ElementMap` queries and the B-spline
  *surface* value class. The 0.4.3 shims for `Geom_BSplineSurface` are published
  and consumed, but a shared `Part.BSplineSurface` needs a surface state type
  first (`ferrocad_geom` only carries `BsplineSurfaceData`, the knots and bounds,
  not the poles). The next real object types are `Part::Spiral`,
  `Part::ProjectOnSurface` and the `Part::FeatureReference`/
  `Part::FeatureGeometrySet` infrastructure. `mapShapes` stays out until the naming
  design is settled (it *defines* element names), and `writeInventor` is Coin-only.
- **Fork releases**: 0.4.3 is published and consumed. It carries the
  `Geom_Surface` periodicity getters and the `Geom_BSplineSurface` mutators, all
  in `TKG3d`, so no wasm image rebuild was needed.

### C. Cross-language gaps (JS & Wasm) — closed

The generated JS/TS facade, the interactive hooks (manipulators, viewport tools), the
scripted recompute loop, and mod events are all in place on JS and Wasm. The closed
detail is in
[`record/2026-12-01-runtime-parity-round.md`](record/2026-12-01-runtime-parity-round.md#the-cross-language-gaps-that-closed-moved-from-the-status-doc).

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
  case still revolves. Filed as [`record/tasks/operation-failure-modelling.md`](record/tasks/operation-failure-modelling.md)
  **F6** / [#40](https://github.com/ferrocad/ferrocad/issues/40); the checked C++ wrapper
  for a case the sampling misses remains on the fork.
- **`makeEvolved` can fault on a straight-line spine.** `Shape.makeEvolved` reaches
  `BRepOffsetAPI_MakeEvolved`; a single straight edge spine `SIGSEGV`s in OCCT. The
  method is present on both engines (the shared-classes gate pins the name), but the
  desktop test leaves the sweep out. Guard the spine before calling the maker when a
  workbench needs this path.

---

## 6. How parity grows (the Strangler Fig rule)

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
