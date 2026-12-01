# The Python API: one contract, two bindings

Status: **in progress**. Landed: the shared document operations (§5), the typed
property protocol and Python `execute` (§5a–5c), the document doorway with
`call`/`dispatch` and a document selector, the geometry doorway with a shape-handle
registry, a shape handle as a property value (`obj.Shape = shape`), and the first
shared class (`FreeCAD._shared`). Not yet: the shared `Part` class, handing the shared
classes out from the facade, and deleting the native classes they replace. §6 has the
itemised list.

This page owns the **Python** surface and the shared-class migration. The cross-runtime
mechanism those classes stand on — the namespace router, the JS value path, the
`ferrocad_protocol` leaf and the schema/generation — landed as steps A–D in
[`script-api.md`](script-api.md), which is the page to read for the doorway itself.

## 1. The problem

FerroCAD runs Python on two interpreters:

| Host | Interpreter | Binding crate | `Part` |
| --- | --- | --- | --- |
| Desktop | CPython (PyO3) | `ferrocad_py`, `ferrocad_part_py` | full upstream API (~46k lines) |
| Browser | RustPython | `ferrocad_shell_pywasm` (`native*.rs`) | a subset (~1.3k lines) |

The **script half** is written once: `python/ferrocad_shell` and the `FreeCAD` /
`FreeCADGui` facades are shared source, and `ferrocad_python_host` answers the whole
`ScriptHost` seam once over the `PythonRuntime` trait (see
[`host-backends.md`](host-backends.md)). That split used to drift too — the two halves
described the same 35 methods twice — and the module doc in
`crates/ferrocad_python_host/src/runtime.rs` records the fix.

The **native classes** the facade calls did not get that treatment. `Document`,
`DocumentObject`, `Part.Shape`, `FreeCAD.Vector` and friends are hand-written twice, once
per interpreter. That is where the class of bug that motivated this note lives:

- `Document.removeObject` existed in `ferrocad_py` but was never forwarded in
  `native.rs`, so deleting anything in the browser reported
  `Document object has no attribute removeObject`.
- `Part.makeCylinder` parsed `pnt`/`angle` in `ferrocad_part_py` but not in
  `native_shapes.rs`, so placing a primitive in the browser raised
  `unexpected keyword argument pnt`.

Both were fixed as bugs. This note is about making the *next* one harder.

## 2. What is inherently twice, and what is not

The **interpreter bridge** is inherently per-engine: holding a reference, raising a
Python exception, entering the GIL versus a RustPython `VirtualMachine`, marshalling a
`PyObjectRef` versus a `Bound<'_, PyAny>`. Nothing can be shared there.

The **API and its semantics** are not inherent. Method existence, names, signatures,
defaults, argument parsing, error text and the effect on the document can all have one
source of truth. Today they do not, because each binding also hand-writes those.

So the target is: *the bridge is twice; the contract is once.*

## 3. What is already shared

Before proposing new work, it is worth naming the pieces that already prevent drift:

- **`ferrocad_core`** — the document, the property model, transactions, recompute,
  `drawable`, and `present` (the editor-text coercion). Both bindings call the same
  functions.
- **`ferrocad_core::present`** — `coerce`/`format` are the one rule for "25" on a length
  and for an enumeration outside its set; the desktop setter, the property pane and the
  JSON doorway all use it.
- **`ferrocad_doc_api`** — the document doorway a non-Rust runtime shares:
  `document`/`names`/`object`/`properties`/`get`/`create`/`set`/`declare`/`delete`/
  `recompute`, each with an optional `"document"` selector, over `DocApi::handle` so a
  Python binding can send values instead of text. The browser's RustPython document
  writes already go through it, and so does every JS/wasm addon.
- **`ferrocad_protocol`** — the leaf the doorway and every host share: the `DocumentApi`
  trait and the document events, so `ferrocad_doc_api` no longer reaches
  `ferrocad_shell_api` for a trait (step C of `script-api.md`).
- **`ferrocad_part::geometry`** — the geometry doorway (`Part.call`): shapes as handles
  from `ferrocad_core::shapes`, so a script can build and measure a shape without a
  shape crossing JSON. Both engines answer it, and `contracts/python-api/part_api.py`
  runs on both.
- **`ferrocad_python_host`** — the `PythonRuntime` trait and `Contract`: which groups of
  the seam a facade implements. The rest is answered once.
- **The shared Python facade** — `python/ferrocad_shell` calls `doc.removeObject`,
  `Part.makeCylinder` and so on; there is no second copy of the *commands*.

What was missing is that the *native methods those calls land on* were duplicated.

## 4. The shared registry handle

A key fact makes a real fix possible: the desktop's `PyDocument.inner` is an
`Arc<Mutex<Document>>` — the exact `DocumentHandle` (`ferrocad_core::application()`)
that the registry stores. `newDocument` in `ferrocad_py` obtains it from
`application().new_document(...)`, not by building a private document. So a desktop
document is the same object the JSON doorway would see when it is active, and the same
code can serve it directly.

## 5. What was done: shared document operations (option 2)

`crates/ferrocad_core/src/ops.rs` now holds the mutating operations as functions over
`&mut Document`, independent of the registry (and re-exported as `ferrocad_doc_api::ops`,
the name the doorway uses):

- `add_object(document, type_id, name, duplicate_labels)`
- `create(document, type_id, name, duplicate_labels, wanted)` — add, touch, apply
  properties and a `Label`
- `remove_object(document, name)` — lookup, remove, and the canonical
  `no object named '…'` error
- `set_property_text(document, object, property, text)` — coercion and the shown value;
  `Label` is a rename
- `recompute(document)` and `names(document, ids)`

The JSON verbs (`dispatch` in `lib.rs`) compose these with their policy: one named
transaction per verb, a recompute, and `DocumentEvent`s. The desktop binding composes
the same functions with *its* policy: `begin_transaction_if_pending`, the typed object
slots (`slotCreatedObject`, `slotDeletedObject`, …) and proxies. `ferrocad_py` (which
already depends on `ferrocad_core`) calls `ops::add_object` / `ops::remove_object`; the
error is enriched at the call site with the document name, but the lookup and the removal
rule are one implementation.

`ops` lives in `ferrocad_core` rather than `ferrocad_doc_api` on purpose. The App-only
`ferrocad_py` extension must not pull the shell/graphics seam (`ferrocad_shell_api` →
`ferrocad_stage` → `ferrocad_graphics`) merely to share a function that needs only the
core; the edition rules in `contracts/editions.json` and the layering in
[`host-backends.md`](host-backends.md) both keep that seam out of the extension. The
doorway re-exports the module, so the public path is still `ferrocad_doc_api::ops`.

This is deliberately **not** "route the desktop's JSON through `DocApi::call`". That
would drag the desktop into the registry's *active* document (a desktop session holds
several, only one active), and would replace its typed-object identity, proxies and
undo/redo with the JSON model. `ops` shares the part both engines must agree on and
leaves the interpreter-facing policy per binding.

A few paths remain binding-specific on purpose, and the reason is the same: they carry
something JSON cannot. `Document.addObject`'s proxies and origin children, `recompute`'s
Python-`execute` loop, and the desktop's **typed** property setter (`setPropertyByName`,
which takes a `Property`, not editor text) all move Python objects or typed values. Their
coercion is still `present`, the same function `ops::set_property_text` calls, so the
*rule* is shared even where the entry point differs. They are the `Contract`
typed-hooks problem, not a document-semantics problem.

## 5a. The typed property protocol (option 3, stage 1)

The property write used to be **text**: the RustPython binding rendered a Python value
with `str()` and the doorway coerced it. That made `obj.DisplayMode = list(...)`,
`obj.Color = [rgba]` and `obj.Placement = …` impossible, and it is why the browser's
creation tools failed after `addProperty`.

The fix is the first slice of option 3, and it is deliberately **not** a second
`py_to_property`:

- `ferrocad_core::ops::value_to_property(current, value)` is the **one** place a value is
  interpreted against its property type. A JSON array on an `App::PropertyEnumeration`
  sets its choices, the same array on an `App::PropertyFloatList` is the list, and the
  same array on a colour is one RGBA value. `ops::set_property_text` is this function
  with a JSON string, so the editor-text and typed routes cannot disagree.
- The doorway (`set`, `declare`) and the `ferrocad_core` ops are the same code the
  desktop and every addon use; `is_write`/`WRITE_VERBS` gained `declare`.
- A binding's only job is `Python value ↔ generic JSON` (`native::py_to_json`), plus the
  tagged values JSON cannot express (`{"$":"vector"}`, `{"$":"placement"}`,
  `{"$":"object"}`). It does **not** know what an array means for a property.

This is the guarantee, stated precisely: **the type-aware rules live in `ops`, once.**
A new value kind is added there and both engines get it; an engine can only get the
marshalling wrong, and the marshalling is small and covered by the end-to-end test
`the_creation_command_builds_a_box_in_the_browser_document` (which builds a real box,
writes the baked `Shape`, declares `DisplayMode`/`Color`, and asserts the enum, colour
and placement stick).

What is still per-engine, and therefore still able to diverge, is the **API**:
constructor arity (`Placement(base)` had to be added), method presence (`addProperty`),
and typed reads for Python-feature objects. That is what §6 removes.

## 5b. The read half

`ops::property_to_value` is the inverse: it turns a `Property` into the same tagged JSON,
and the doorway gained a `get` verb. On a host that owns the registry the RustPython
object seeds its dict with **typed** values — `obj.Points` is a list, `obj.Closed` a
bool, a length a `Quantity` (with the number protocol's `float` slot), a link its object;
a fixed-payload host keeps the rendered strings. The rules are in `ops`; the binding only
rebuilds its own values from the tags (`native::json_to_py`).

## 5c. Python `execute`

The one genuinely interpreter-bound piece is `proxy.execute(obj)` for a
`Part::FeaturePython`. The **policy** is core's — `recompute` returns the pass, core
records a request with `take_python_pending`, the binding serves it and purges the
object; only the call is per-engine. The browser registers the plain Python-feature
object types (`ferrocad_part_py`'s live in a PyO3 crate the wasm build cannot link),
keeps the proxy from `addObject`, and drains the requests between passes exactly as the
desktop's CPython binding does. `State`/`getStatusString` read the live document, so a
failed rebuild is visible instead of silently committed.

With this the polyline — `addObject(type, name, proxy, …)` + declared
`Points`/`Closed`/`Thickness` + `proxy.execute` — runs in the browser. What remains from
§6 is the **API**: constructors, method presence, and the class definitions still
hand-written once per engine.

## 6. The next step: one API in shared Python (option 3)

### What has landed

`ferrocad.call(request) -> response` exists on both engines, with a value-level twin —
`ferrocad.dispatch(request) -> response` over the shared `DocApi::handle` — so a
Python caller does not turn its dict into text for Rust to parse again. Every verb
also accepts an optional `"document": name` selector, so a handle can address a document
that is not the active one — the reason a shared class is viable on the desktop at all. A named document that
is not open is refused with its name; asking `document` with no selector still answers
`null` rather than raising, because a browser script legitimately runs before a
document exists.

`python/FreeCAD/__init__.py` now defines `Document` and `DocumentObject` **once**, over
`ferrocad.call`, and installs them as `FreeCAD._shared`. They cover the object subset
the parameter workbench needs: `addObject`, `getObject`, `Objects`, `removeObject`,
`recompute`, `addProperty`, `PropertiesList`, `Label`, `TypeId`, `State`,
`getStatusString`, typed property reads and writes. The `object` verb returns one
object's row (label, type, property rows, state and status), so a handle does not fetch
the whole document to answer a `Label` read.

`State` and `getStatusString` used to be written out in both bindings. The rule now
lives in `ferrocad_core::present::object_state` / `object_status`, and the two native
getters, the payload and the shared class all call it. A `names` verb answers the
object list without the property rows, because `Objects` and `getObject` used to fetch
the whole payload to learn a few names.

The native classes remain what the facade returns; the shared ones are adopted
incrementally, so a bug in the shared layer cannot take the desktop's typed object
identity or undo with it.

The guard (§7) is the cross-engine contract: `contracts/python-api/object_api.py` runs
under CPython (`ferrocad_py`) and RustPython (`ferrocad_shell_pywasm`) and both must
print `contracts/python-api/object_api.expected` exactly. A shared class that one engine
cannot run is a red test, not a browser report.

**The geometry doorway** is the other half a shared `Part` needs. A kernel shape cannot
travel as JSON, so `makeBox`/`makeCylinder` park the result in
`ferrocad_core::shapes` and answer `{"$": "shape", "id": N}`; `volume`, `boundBox`,
`tessellate` and `release` take that handle back. The verbs live in
`ferrocad_part::geometry` — one implementation, reached as `Part.call(request)` from
both bindings (the `"part"` namespace of the doorways' router, so
`ferrocad.call({"namespace": "part", …})` reaches the same verbs) — and the registry is in core because its entry is an
`ExtensionValue`, the same opaque payload a `Part::PropertyPartShape` holds, so an id
can become a property value later without core ever naming the kernel. The contract is
`contracts/python-api/part_api.py`, run by `ferrocad_part_py/tests/part_api_contract.rs`
and `ferrocad_shell_pywasm/tests/part_api_contract.rs`; it builds a box, measures it
(12000 mm³, 5800 mm², 60×40×5 bounds), meshes it, builds a cylinder (6283.2 mm³) and
checks both refusals. Geometry calls are kernel-bound (milliseconds), so the JSON
overhead the doorway pays is irrelevant on this side of the API.

A handle **is** a property value: `ops::tagged_to_property` accepts
`{"$": "shape", "id": N}` for a `Property::Extension`, and checks that the payload
types match, so a shape cannot be assigned to a shape list or a mesh. The document
stores a clone, which keeps the shape's identity, so `property_to_value` finds the
handle again and reads the same id back — the contract asserts that round trip. A shape
the kernel rebuilt (a `Part::Box`'s recompute) is a new identity and still reads as
`null`, which is what it answered before handles existed.

The target end-state is still to move the classes into shared Python and shrink the
per-engine code to the two doorways plus the typed hooks:

```text
python/Part/__init__.py          one class, both engines   (phase 2)
python/FreeCAD/__init__.py       one facade, both engines  (phase 3)
        │
        │  ferrocad.call / ferrocad.dispatch   document doorway  (exists)
        │  Part.call                           geometry doorway  (exists)
        ▼
ferrocad_doc_api / ferrocad_part::geometry    one Rust implementation
        ▲
ferrocad_py (CPython) ──┐                 per-engine: interpret Python,
ferrocad_shell_pywasm ──┘                 expose the two doorways, typed hooks
```

The pieces:

1. **A shape-handle registry.** *(Landed: `ferrocad_core::shapes`.)* It holds
   `ExtensionValue` rather than a kernel type, which is what lets it sit in core; the
   Part crate is the only thing that knows what is inside an entry.
2. **A geometry doorway** mirroring the document one. *(Started: `makeBox`,
   `makeCylinder`, `volume`, `boundBox`, `tessellate`, `release` in
   `ferrocad_part::geometry`, as `Part.call`. Assigning a handle to `obj.Shape` is done —
   item 7.)* Still to come: `cut`/`fuse`/`common`, `translate`/`rotate` and element
   enumeration (items 3–5).
3. **The shared class.** `Part`, `Document`, `DocumentObject`, `Vector`, `Placement`, …
   move into `python/`, over the two doorways (`ferrocad.call`/`dispatch` and
   `Part.call`). Both engines install the same source (the RustPython host already
   installs the facade this way).
4. **Per-engine code shrinks to the protocol.** The bridge still marshals, but only for
   the doorway values and the typed hooks `stage_meshes`, `tool`,
   `inventor_scene`, `event_listener` — the `Contract` groups that move Python objects
   and are measured (`display` is 35 ms typed vs 1.3 s as text on a 1.24 M-triangle
   document; see `runtime.rs`).

### What is left

The two doorways exist and the shared classes are written over them. What is left is the
*surface*: handing those classes out from the facade, growing the geometry verbs the
shared `Part` needs, and deleting the native copies (states as of 2026-12-01). The
cross-runtime mechanism — routing `part` as a namespace, the JS value path, the schema
and its generated facades — landed as steps A–D in [`script-api.md`](script-api.md) and
is **done**; the table below is the Python surface only.

| # | Item | State | Where |
| --- | --- | --- | --- |
| 1 | Shape-handle registry (`id → ExtensionValue`) | done | `ferrocad_core::shapes` |
| 2 | `makeBox`, `makeCylinder`, `volume`, `boundBox`, `tessellate`, `release` | done | `ferrocad_part::geometry` |
| 3 | `makeSphere`, `makeCone`, `makeCompound`, `makePolygon`, `Wire`, `Face` | missing | `ferrocad_part::geometry` |
| 4 | Shape reads: `Area`, `CenterOfMass`, `ShapeType`, `Faces`/`Edges`/`Vertexes`/`Solids`/`Shells`/`Wires`, `Surface`, `Curve`, `isValid`, `isNull` | missing | same |
| 5 | Shape edits: `cut`, `fuse`, `common`, `translate`, `rotate`, `Placement` (read **and** write) | missing | same |
| 6 | The tessellation payload (`positions`/`normals`/`triangles`), not just counts — for `Shape.tessellate`; the viewport keeps using the typed display hook | missing | same |
| 7 | `obj.Shape = shape`: `{"$":"shape","id":N}` in `ops::value_to_property` for `Property::Extension`, and the reverse in `property_to_value` | done | `ferrocad_core::ops` |
| 8 | The shared `Part` class over `Part.call` | missing | `python/Part/` |
| 9 | The facade hands out `_shared.Document`/`DocumentObject` | missing | `python/FreeCAD/__init__.py` |
| 10 | Gaps before adoption: `ViewObject`/`Visibility`, undo/redo and transactions, `save`/`open`/`FileName`, object identity (`obj is doc.getObject(…)`), proxies in `addObject` | missing | `python/FreeCAD/__init__.py` |
| 11 | Delete the native `Document`/`DocumentObject`/`Part` classes | missing | `native.rs`, `native_shapes.rs`, `ferrocad_part_py` |
| 12 | A member/signature manifest as a second gate | done | `contracts/python-api-manifest.json`, generated by `tools/script_api.py` and checked in CI (schema and generation: `script-api.md` §4.4) |

Two notes on order. **The browser can adopt before the desktop**: its native objects
already rebuild the document payload on every access, so the shared class is faster
there (§8), while the desktop's adoption must keep typed object identity for
`ferrocad_part_py`'s converters. And **a shared `Part` needs the doorway to cover what
`native_shapes.rs` covers** (items 3–6): a handle can now be measured and assigned, so
the class can start, but it cannot be *complete* until the constructors, the element
lists and the booleans are verbs. Item 6 (the tessellation payload) is only for
`Shape.tessellate`; the viewport draws through the typed display hook and does not need
it.

### Phasing

1. ~~**Shape registry + a minimal geometry doorway** (`makeBox`/`makeCylinder`/`Volume`/
   `BoundBox`/`tessellate`) and a conformance test that the same calls answer identically
   from both engines.~~ Done — `contracts/python-api/part_api.py`.
2. **Move the `Part` subset the browser ships** into `python/Part/`, once the doorway
   covers it (items 3–7 of the table above — `native_shapes.rs` is the list to measure
   against: six `make*`, six element lists, booleans and transforms). The desktop's
   fuller `ferrocad_part_py` keeps its extra methods; the shared class is the single
   source for the overlap, and the desktop module re-exports it for the rest.
3. **Move `Document`/`DocumentObject`** onto the existing document doorway. *(Started:
   `FreeCAD._shared` is that class; the facade has yet to hand it out.)* The gaps in
   item 10 come first on this path: a game script reads `Visibility` and saves, and a
   parameter script checks `obj is doc.getObject(name)`. The typed object identity and
   the slot observer model are re-expressed in Python over the event sink, not
   re-implemented in Rust.
4. **Delete the duplicated native classes** once the shared ones own the behaviour; the
   per-engine crates keep only the bridge and the typed hooks.

### Costs and risks

- **JSON round-trips on shape properties.** Acceptable for human-speed script work (the
  project already states this for the document doorway), but it is a real cost on a
  hot path; the typed hooks exist precisely to avoid it where it is measured.
- **Object identity.** `obj is doc.getObject("Box")` and `shape.Placement.Base.x = …`
  must keep working. Python-side caching over ids can preserve identity; live views need
  a setter path (or a documented value-only cut, as `native_shapes` already states).
- **The desktop API is a superset.** Option 3 must not force the desktop down to the
  browser's subset; the shared class owns the *common* subset and the desktop adds the
  rest.
- **Handle lifetime.** A shape handle lives in `ferrocad_core::shapes` until `release`;
  the shared wrapper should release on `__del__`, and the registry has no eviction, so a
  script that builds thousands of shapes without dropping them grows it. The document
  still holds its own copy once a shape is assigned, so releasing after assignment is
  safe.
- **Migration size.** This is a multi-release change, not a bug fix. Each phase must keep
  the desktop's typed behaviour and the browser's boot green.

## 7. The guard (implemented)

The structural changes above make the API one source; the guard proves the two engines
still agree while that migration is in progress. It is in the tree:

- `contracts/python-api/object_api.py` is the script, `.expected` the answer;
  `crates/ferrocad_py/tests/python_api_contract.rs` runs it under CPython (through the
  shared `FreeCAD` facade) and `crates/ferrocad_shell_pywasm/tests/python_api_contract.rs`
  runs the same file under RustPython;
- `contracts/python-api/part_api.py` is the geometry script, run by
  `ferrocad_part_py/tests/part_api_contract.rs` (CPython) and
  `ferrocad_shell_pywasm/tests/part_api_contract.rs` (RustPython);
- `contracts/python-api/object_api.py` also asserts that `ferrocad.call` (text) and
  `ferrocad.dispatch` (values) answer the same request identically, which is what lets a
  binding choose the cheaper route without drifting.

A difference is a red test on both sides.

It has already paid for itself: it caught the browser's `Document.Objects` (and
`drawableObjects`/`UndoCount`/`RedoCount`) reading the row snapshot instead of the live
document, and later that a link read through `dispatch` was a native object in the
browser and a shared one on the desktop. New scripts are added to
`contracts/python-api/` as classes move; the member/signature manifest in §6 (item 12)
catches *presence* drift that a behavioural script cannot.

## 8. What it costs

JSON is the host boundary's language (the JS half and the wasm export speak it), but a
Python binding does not have to serialize: `ferrocad.dispatch(request) -> response`
takes and returns Python values over the same `DocApi::handle`, and the shared classes
prefer it. `ferrocad.call` keeps the string form; the page installs both, and the
shipped addons plus the generated `js/ferrocad` facade use `dispatch`.

Measured on 2026-11-30 (Linux, release build; the absolute numbers belong to the
machine, the ratios are the point):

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
native classes rebuild the document's row payload on each access (734 µs for one
object; 647 µs for one write), while the doorway edits the core directly. That is the
direction the migration wants: the shared class is not a tax on the browser, it is a way
out of the snapshot.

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
value conversion in Python. That is the price of one class on two interpreters, paid
once instead of written twice, and it is the floor until the typed hooks in §6 replace
the per-call marshalling for the paths that are measured.

## 9. Non-goals

- **One interpreter.** Running RustPython on the desktop, or CPython-in-wasm in the
  browser, would remove the double bridge entirely, but it drags the C-ABI/OCCT work in
  `kernel-state-sharing.md` with it and is far riskier than the drift it removes. Not
  proposed.
- **A second document model.** `ferrocad_doc_api` stays the one document API; the
  geometry doorway (`ferrocad_part::geometry`) carries shapes beside it, not a competing
  document path.
- **Shapes as JSON.** A `TopoDS_Shape` is not a value; the doorway passes a handle and
  the registry keeps the geometry. A future alternative (serialise BREP into the request)
  would be slower and is not planned.
