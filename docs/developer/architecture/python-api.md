# The Python API: one contract, two bindings

This page describes the Python architecture. The decisions behind it, the alternatives
considered and the measurements are in the design record:
[`python-api.md`](../../project/tasks/python-api.md).

Companion to [`script-api.md`](script-api.md) (the cross-runtime doorway),
[`python-bindings.md`](python-bindings.md) (the binding layers),
[`host-backends.md`](host-backends.md) (the `ScriptHost` seam),
[`property-types.md`](property-types.md) (the property registry) and
[`property-value-extension.md`](property-value-extension.md) (extension property values).

## Scope and parity

The browser is a **subset by construction**, not a smaller copy of upstream's API. Both
engines run the same shared Python source (`python/FreeCAD`, `python/_part_shared.py`) over
the same doorway; the browser's Rust is the interpreter bridge and the typed hooks, not a
second API.

Three parity questions are easy to conflate:

- **Shared-contract parity.** CPython and RustPython expose the same shared subset,
  identically. The cross-engine contracts (`object_api.py`, `part_api.py`) enforce it.
- **Backend parity.** The browser *application* behaves like the desktop application —
  commands, document, providers. That is a product goal tracked by
  [`backend-parity.md`](../../project/record/tasks/backend-parity.md); it is about the
  app, not the completeness of the Python API.
- **Upstream API parity.** Our Python surface equalling FreeCAD's full API. It is not
  the design: the desktop is the superset, the shared class owns the common subset, and
  the geometry doorway is deliberately flatter than upstream's class hierarchy
  (`makeSphere`/`cut`/`area` rather than `Part.Shape` methods and `Geometry` classes).
  Coverage grows where the shipped mods and workflows need it, not by porting the
  upstream API wholesale.

## 1. The model

FerroCAD runs Python on two interpreters:

| Host | Interpreter | Binding crate | `Part` |
| --- | --- | --- | --- |
| Desktop | CPython (PyO3) | `ferrocad_py`, `ferrocad_part_py` | full upstream API |
| Browser | RustPython | `ferrocad_shell_pywasm` (`native*.rs`) | a subset |

The **bridge is twice; the contract is once**. Holding a reference, raising a Python
exception, entering the GIL versus a RustPython `VirtualMachine` are per-engine. Method
existence, names, signatures, defaults, argument parsing, error text and the effect on
the document are one source.

The design is one facade and one class set in shared Python over two Rust doorways, with
each engine keeping only its bridge and the typed hooks:

```text
python/_part_shared.py           one class set, both engines
python/FreeCAD/__init__.py       one facade, both engines
        │
        │  ferrocad.call / ferrocad.dispatch   document doorway
        │  Part.call                           geometry doorway
        ▼
ferrocad_doc_api / ferrocad_part::geometry    one Rust implementation
        ▲
ferrocad_py (CPython) ──┐                 per-engine: interpret Python,
ferrocad_shell_pywasm ──┘                 expose the two doorways, typed hooks
```

## 2. What is shared

- **`ferrocad_core`** — the document, the property model, transactions, recompute,
  `drawable`, and `present` (the editor-text coercion). Both bindings call the same
  functions.
- **`ferrocad_core::present`** — `coerce`/`format` are the one rule for "25" on a length
  and for an enumeration outside its set; the desktop setter, the property pane and the
  JSON doorway all use it.
- **`ferrocad_core::ops`** — the mutating operations over `&mut Document`, re-exported as
  `ferrocad_doc_api::ops`. The JSON verbs and the desktop binding compose them with
  their own policy.
- **`ferrocad_protocol`** — the leaf the doorway and every host share (the `DocumentApi`
  trait and the document events), so the doorway does not reach `ferrocad_shell_api` for
  a trait.
- **`ferrocad_doc_api`** — the document doorway: `document`/`names`/`object`/
  `properties`/`get`/`create`/`set`/`declare`/`delete`/`recompute`, each with an optional
  `"document"` selector, over `DocApi::handle` so a binding sends values instead of text.
- **`ferrocad_part::geometry`** — the geometry doorway (`Part.call`): shapes as handles
  from `ferrocad_doc_api::handles`, so a script builds and measures a shape without a
  shape crossing JSON.
- **`ferrocad_python_host`** — the `PythonRuntime` trait and `Contract`: which groups of
  the seam a facade implements. The rest is answered once.
- **The shared Python facade** — `python/ferrocad_shell` calls `doc.removeObject`,
  `Part.makeCylinder` and so on; there is no second copy of the *commands*.

## 3. The shared registry handle

The desktop's `PyDocument.inner` is an `Arc<Mutex<Document>>` — the exact
`DocumentHandle` (`ferrocad_core::application()`) the registry stores. `newDocument`
obtains it from `application().new_document(...)`, not by building a private document.
A desktop document is therefore the same object the JSON doorway sees when it is active,
and every verb's optional `"document"` selector lets a shared class address one that is
not active.

## 4. Values and properties

One function interprets a value against its property type:
`ops::value_to_property(current, value)`. A JSON array on an `App::PropertyEnumeration`
sets its choices, the same array on an `App::PropertyFloatList` is the list, and the
same array on a colour is one RGBA value. `ops::set_property_text` is this function with
a JSON string, so the editor-text and typed routes cannot disagree.

`ops::property_to_value` is the inverse. On a host that owns the registry, the
RustPython object seeds its dict with typed values — `obj.Points` is a list, `obj.Closed`
a bool, a length a `Quantity`, a link its object; a fixed-payload host keeps the rendered
strings. A binding's only job is `Python value ↔ generic JSON` plus the tagged values
(`{"$": "vector"}`, `{"$": "placement"}`, `{"$": "object"}`, `{"$": "shape"}`); it does
not know what an array means for a property.

The one genuinely interpreter-bound piece is `proxy.execute(obj)` for a
`Part::FeaturePython`. The policy is core's: `recompute` returns the pass, core records
a request with `take_python_pending`, the binding serves it and purges the object. The
browser registers the plain Python-feature object types, keeps the proxy from
`addObject`, and drains requests between passes exactly as the desktop does.

## 5. The two doorways

**Document.** `ferrocad.call(request)` and its value twin `ferrocad.dispatch(request)`
reach the same `DocApi`. Every verb takes an optional `"document": name`; a named
document that is not open is refused with its name, while asking `document` with no
selector answers `null` when none is active (a browser script legitimately runs before a
document exists). `State` and `getStatusString` are `ferrocad_core::present`'s rules, so
the native getters, the payload and the shared class agree.

**Geometry.** The constructors (`makeBox`, `makeCylinder`, `makeSphere`, `makeCone`,
`makeCompound`, `makeWire`, `makeFace`, `makePolygon`, `makeVertex`, `makeSolid`,
`makeShell`, `makeCompSolid`, `makeLoft`, `makeRuledSurface`, `makePipe`,
`makeFilledFace`) park a shape in `ferrocad_doc_api::handles` and answer
`{"$": "shape", "id": N}`; `cut`/`fuse`/`common` combine handles,
`translate`/`rotate`/`setPlacement` move them, `placement` reads the placement a handle
records, `makeOffset`/`makeThickness`/`sew`/`connectEdgesToWires` edit them,
`volume`/`massProperties`/`area`/`centerOfMass`/`shapeType`/`isValid`/`isNull`/
`surfaceType`/`surface`/`curveType`/`curve`/`vertexPoint`/`boundBox`/`tessellate`
measure them, `faces`/`edges`/`vertexes`/`solids`/`shells`/`wires`/`outerWire` enumerate
their sub-shapes, and `release` drops a handle. `Part.call(request)`
is the alias, and the same verbs are the `"part"` namespace of the router. A handle **is** a property value: `ops::tagged_to_property`
accepts it for a `Property::Extension` and checks the payload types, so a shape cannot be
assigned to a shape list or a mesh. The document stores a clone, which keeps the shape's
identity, so `property_to_value` reads the same id back; a shape the kernel rebuilt is a
new identity and reads `null`.

## 6. The shared classes

`python/FreeCAD/__init__.py` defines `Document` and `DocumentObject` once, over
`ferrocad.call`/`dispatch`, and installs them as `FreeCAD._shared`. They cover the object
subset the parameter workbench needs (`addObject`, `getObject`, `Objects`, `removeObject`,
`recompute`, `addProperty`, `PropertiesList`, `Label`, `TypeId`, `State`,
`getStatusString`, typed property reads and writes) plus what adoption needed: one wrapper
per document and per object (so `obj is doc.getObject(name)` and `link.Base is target`),
`ViewObject` with view-property forwarding (`box.Visibility = False`), proxy storage and a
and `recompute` that drains `proxy.execute(obj)`, `UndoCount`/`RedoCount`/`drawableObjects`
from the payload, `Meta`/`settings` through the native store, and grouped transactions
(`openTransaction`/`commitTransaction`/`abortTransaction` over the same core stack, with
`undo`/`redo` and the event buffer). The browser hands it out (`_use_shared_documents`);
a fixed-payload host answers the read verbs from the payload it booted with, refuses
writes, and accepts the transaction controls as no-ops.

`python/_part_shared.py` defines `Shape`, `Surface`, `Curve` and the module functions
(`makeBox`, `makeCylinder`, …) once, over `Part.call`. Its values are the facade's:
`FreeCAD.Vector`, `FreeCAD.Placement` and `FreeCAD.BoundBox` come out, and the same
objects are accepted back, so a script that reads `shape.CenterOfMass.x` or assigns
`shape.Placement = FreeCAD.Placement(…)` behaves as it does over the native class.
(`tessellate` returns the display mesh's plain lists; wrapping a large mesh into
`Vector` objects is a real cost.) The `FreeCAD` import is lazy and its failure is an
error — there is no silent fallback to lists.

The class hierarchy is shared too: `_part_shared` defines `Shape` plus the eight
topology subclasses (`Vertex`, `Edge`, `Wire`, `Face`, `Shell`, `Solid`, `CompSolid`,
`Compound`). A handle carries `shapeType` (the kernel's kind), so `_from_handle`
chooses the class in O(1) and `isinstance(box.Faces[0], Part.Face)` no longer needs a
doorway call. The constructors (`Wire(edges)`, `Face(wires)`, `Compound(shapes)`, …)
build through the same verbs.

Both engines run it in the guard — CPython imports the source from disk, RustPython
gets the same source embedded — and `contracts/python-api/part_class.py` prints one
expected answer for both, type assertions included.

Both install it, too. The browser runtime attaches it as `Part._shared` at boot, from
`python/` when the host has a tree and from the embedded payload otherwise; so does the
desktop boot (`ferrocad_shell_python`), and `python/Part.py` repeats it for a host
interpreter that imports the extension from disk.

`Document`, `DocumentObject` and `Part` are shared Python source over the doorways; each
engine installs the same classes, and its bridge keeps only the typed hooks a class
cannot express. The browser's `Part` and documents are now the shared classes alone:
`native_shapes.rs` keeps only the typed hooks (`Part.call`/`dispatch`, `_mesh_binary`,
`_release`) and `install` fills the class, constructor and `show` names; `native.rs` keeps
the value types and the thin hooks (`_view_object`, `_meta_*`, `_document_settings`,
`_recompute`, `_register_python_features`). The desktop's `ferrocad_part_py` still hands
out its native `PyShape`, but every shape entry point now accepts a shared handle:
`Part.Shape(shared)` lifts it to a native wrapper, the free functions and shape lists
resolve it, and `obj.Shape = shared` stores the handle's geometry (the property keeps the
recorded placement and the display memo). `Shape.mesh(binary=True)` on the lifted shape is
the handle's typed mesh, so the display path is unchanged (`shared_shape_input.rs`). The
class stays native until the typed-only methods have a shared home and the native
subclass hierarchy has a shared equivalent; the desktop's native `Document` stays too.

## 7. The guard

The guard proves both engines agree on the same script:

- `contracts/python-api/object_api.py` is the script, `.expected` the answer;
  `ferrocad_py/tests/python_api_contract.rs` runs it under CPython and
  `ferrocad_shell_pywasm/tests/python_api_contract.rs` under RustPython.
- `contracts/python-api/part_api.py` is the geometry script, run by
  `ferrocad_part_py/tests/part_api_contract.rs` and
  `ferrocad_shell_pywasm/tests/part_api_contract.rs`.
- `contracts/python-api/part_class.py` is the shared `Part` class, run by
  `ferrocad_part_py/tests/part_class_contract.rs` and
  `ferrocad_shell_pywasm/tests/part_class_contract.rs`; two install tests assert that a
  booted runtime hands it out as `Part._shared` — `part_shared_install.rs` for the
  RustPython host, `ferrocad_parametric/tests/part_class_install.rs` for the desktop's.
- `contracts/python-api/mesh_class.py` is the shared `Mesh`/`MeshPart` surface, run on
  both engines (`ferrocad_mesh_py`/`ferrocad_shell_pywasm`);
  `ferrocad_shell_pywasm/tests/shared_document.rs` pins the shared document's identity,
  proxies, view forwarding and fixed-payload reads.
- `object_api.py` also asserts that `ferrocad.call` and `ferrocad.dispatch` answer the
  same request identically.

A difference is a red test on both sides. A new class or verb adds a script beside it in
`contracts/python-api/`; `contracts/python-api-manifest.json` indexes the namespace
schemas, and `contracts/python-api/shared-classes.json` lists the members and signatures
the shared `Part` and `Mesh` surfaces and the `FreeCAD` facade's shared classes declare,
so the *presence* drift a behavioural script cannot catch fails
`tools/script_api.py --check`. That manifest is parsed, not imported, so it needs no host
interpreter.

## 8. Performance

JSON is the host boundary's language, but a Python binding does not have to serialize:
`dispatch` takes and returns Python values over the same `DocApi::handle`, and the shared
classes prefer it. `call` keeps the string form for hosts that only have it.

The shared class is a **script-speed** API on the desktop (a few microseconds per
property, fine for a command and wrong for a per-frame path). In the browser it is now
the only document path, and it is faster than the native projection it replaced: on the
2026-12-01 release run `doc.Objects` (one object) is 11.3 µs and `doc.getObject` 9.9 µs,
against ≈ 650–730 µs for the payload rebuild; `doc.UndoCount` is 11.0 µs because the
`document` verb's `objects: false` answers the header alone (it was 188 µs when the verb
rendered every object's property rows). The measured tables are in the design record (§5).

## 9. Boundaries

- **`ops` in core, not the doorway.** It needs only the document; the App-only extension
  must not pull the shell/graphics seam.
- **The registry handle is shared**, not copied: one `DocumentHandle` per document.
- **Shapes are handles, never JSON.** The registry keeps the geometry; a handle is the
  id a script passes.
- **One document model.** The geometry doorway carries shapes beside the document API,
  not a competing document path.
