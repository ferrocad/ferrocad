# The script API: one doorway, four runtimes

Status: **plan**. Nothing here is implemented unless it is marked *exists*. This note
supersedes the cross-runtime parts of
[`python-api.md`](python-api.md) §6; that page remains the record of what landed for
Python and of the shared-class migration.

## 1. The problem

Four runtimes cross the same boundary, and each one has its own way of crossing it:

| Runtime | Bridge crate | Values | What it speaks today |
| --- | --- | --- | --- |
| CPython | `ferrocad_py` | `Bound<'_, PyAny>` | `ferrocad.call` / `dispatch`, plus hand-written `Document`/`DocumentObject` |
| RustPython | `ferrocad_shell_pywasm` | `PyObjectRef` | the same doorways, plus its own hand-written classes |
| Browser JS | `ferrocad_shell_js`, `ferrocad_shell_web` | `JsValue` | `ferrocad.call(json) -> json` only |
| Wasm addon | `ferrocad_shell_wasm` | JSON bytes | `DocumentApi`, wrapped read-only |

The duplication is therefore three-axis, not one:

- **classes** — `Document`, `DocumentObject` and `Part.Shape` are written once per
  interpreter in Rust (`native.rs`, `native_shapes.rs`, `ferrocad_part_py`);
- **plumbing** — Python had `json.dumps`/`json.loads` on every call until
  `ferrocad.dispatch`; JS still does, and `mods/Explode.js` parses placement *text*;
- **policy** — the read-only rule lives in `is_write`, which knows only the document
  verbs, so `Part.call` has no equivalent.

The Python half has a fix that JS cannot share: the classes are Python source
(`python/FreeCAD`, and the `Part` class to come), so one implementation runs on both
interpreters. JS has no such option, which is why it needs a different answer:
generation from one schema.

## 2. The layers

```text
Layer 4  Language facades
         python/FreeCAD + python/Part      shared source, both Pythons
         js/ferrocad                       generated from the schema (plan)
Layer 3  Runtime bridges (per engine)
         ferrocad_py | shell_pywasm | shell_js | shell_wasm
         one job: interpreter value  <->  ApiValue, plus the measured typed hooks
Layer 2  The doorway (one crate: ferrocad_doc_api, later ferrocad_api)
         document verbs, handle table, namespace router, schema, coercion policy
Layer 1  Domain
         ferrocad_core      (DNA: document, properties, transactions, recompute)
         ferrocad_part      (a namespace: geometry verbs, shape payload)
         ferrocad_mesh, ferrocad_bim, …
```

Two invariants make the layers hold:

1. **Core names no kernel and no runtime.** It stores `ExtensionValue` opaquely, and its
   `ops` functions are typed Rust over `&mut Document`. It does not know what a shape is.
2. **Exactly one place translates.** The doorway turns interpreter values into the
   protocol and back; the bridges never interpret a verb.

## 3. What exists

- **`ferrocad_core`** — the document, properties, transactions, recompute, `present`
  (editor-text rules), `ops` (typed mutations), `ExtensionValue`, and `shapes` (a
  process-wide handle table whose entries are opaque `ExtensionValue` values).
- **`ferrocad_doc_api`** — the document doorway: `document`, `names`, `object`,
  `properties`, `get`, `create`, `set`, `declare`, `delete`, `recompute`, each with an
  optional `document` selector; `call` (text) and `dispatch`/`handle` (values) share one
  implementation; `payload` is the protocol's response shape.
- **`ferrocad_part::geometry`** — the geometry doorway: `makeBox`, `makeCylinder`,
  `volume`, `boundBox`, `tessellate`, `release`, reached as `Part.call` from both
  Python bindings. A handle is `{"$": "shape", "id": N}`, and `ops` accepts it as a
  property value (item 7 of `python-api.md`).
- **Python** — `FreeCAD._shared` (Document/DocumentObject over the doorway) and two
  cross-engine contracts (`object_api.py`, `part_api.py`) run on both interpreters.
- **JS** — `ferrocad.call(json)` only. Addons hand-roll requests and parse text.
- **Wasm** — `ferrocad_shell_wasm::read_only` wraps a `DocumentApi`; the refusal list is
  `is_write`.

## 4. The additions

### 4.1 The handle table

`ferrocad_core::shapes` already is a type-erased handle table: the entry is an
`ExtensionValue`, whose `type_name()` is the tag (`Part::PropertyPartShape`). What is
missing is that the tag is checked in `ops` rather than exposed by the table.

Plan: surface the tag (`shapes::type_tag(id) -> Option<&str>`, and an `insert` that
returns it with the id), keep the table in core, and generalise the name to `handles`
only when a second namespace uses it. A separate `ApiValue` enum is **not** part of this
step: the wire is `serde_json::Value` plus tag conventions today, and a parallel value
type would add a conversion layer before anything needs it. If schema validation later
requires one, it belongs at the doorway boundary, not in the document model.

### 4.2 The namespace router

Today there are two doorways with two envelopes: `ferrocad.call` and `Part.call`. They
should be one.

- A `NamespaceHandler` trait: `fn handle(&self, request: Value) -> Result<Value, String>`
  and `fn verbs(&self) -> VerbSet` (which verbs read, which write — per namespace).
- `ferrocad_doc_api` owns the router, the envelope and the version; it registers the
  `"doc"` namespace itself. The host registers `ferrocad_part::geometry` as `"part"`
  (the same startup that calls `ferrocad_part::register`), and `ferrocad_mesh` later.
- Requests name the namespace: `{"namespace": "part", "call": "makeBox", …}`. A missing
  namespace means `"doc"`, so every existing request keeps its meaning and the
  `ferrocad.call` text form is unchanged.
- `Part.call(request)` stays as an alias of `{"namespace": "part"}` until the shared
  `Part` class consumes the router; then it can go.
- Policy moves with it: `is_write` becomes a per-namespace answer, and a read-only host
  can decide about geometry verbs explicitly (they do not write the document; they do
  allocate handles, which is a different limit).

### 4.3 The JS value path

The page and QuickJS get `ferrocad.dispatch(request: object) -> object`, over the same
router, with a `JsValue <-> serde_json::Value` converter in `ferrocad_shell_js`
(booleans before numbers, strings before arrays, objects as dicts). `ferrocad.call`
stays for bundles that prefer strings and for the wasm ABI.

This is the single largest ergonomic win left: every addon currently does
`JSON.parse(api.call(JSON.stringify(...)))` and interprets rendered text. The converter
is small and lives with the bridge, where the interpreter type already is.

### 4.4 The schema and generation

Only after the router exists. Each namespace declares its classes, methods, argument
names, defaults and doc comments; `xtask api-gen` reads the registry and writes:

- `js/ferrocad/*.js` and `*.d.ts` — so a JS addon writes `Part.makeCylinder(r, h, { pnt, angle })`;
- `python/*.pyi` — stubs only. The Python *classes* stay shared source; generation
  would add a build step without removing a second implementation;
- `contracts/python-api-manifest.json` — the manifest `python-api.md` item 12 proposes,
  with the schema as the manifest rather than a second description.

A schema describes signatures, not behaviour. Kernel logic stays behind the verbs, so a
generated facade cannot drift from the implementation — only from the signature, which
is what the generated check covers.

## 5. The order

| Step | Work | Acceptance |
| --- | --- | --- |
| **A** | Router + `"part"` namespace + per-namespace policy | `object_api.py` and `part_api.py` unchanged; a new line proves `ferrocad.call` and `ferrocad.dispatch` reach `part` identically; no new dependency edges |
| **B** | `ferrocad.dispatch` in `ferrocad_shell_js` (and the page shim) | a JS addon test that uses it; the existing `call` path still works |
| **C** | *(optional)* move `DocumentApi`/`DocumentEvent`/`is_write` into a leaf `ferrocad_protocol` crate | `ferrocad_doc_api` depends on `ferrocad_core` + `serde_json` + that leaf only; 6 hosts compile |
| **D** | Schema + `xtask api-gen` for JS (and `.pyi`) | generated files checked in CI, like `api_docs.py --check` |

A is behaviour-preserving and is the prerequisite for B and D. C is pure dependency
hygiene: `DocumentApi` and `DocumentEvent` are used by `shell_js`, `shell_wasm`,
`shell_python`, `shell_web` and two addon tests, so they must move to a leaf both
`shell_api` and `doc_api` can depend on — not into `doc_api`, which would invert the
edge. It is only worth doing if the compile-time saving matters.

## 6. What this does not do

- **Not inverting the seam now.** `ferrocad_py` already depends on `ferrocad_doc_api`;
  `ferrocad_shell_api` is pure (types, stage, inventor, geom — no gpui, no GPU, no
  kernel), so the edition rules already allow the edge. The remaining gain is compile
  time, not capability.
- **Not moving `ops` out of core.** It is the typed mutation layer both engines call;
  only the value coercion is doorway-specific, and only the doorway calls it today.
- **Not a typed `ApiValue` yet.** See §4.1.
- **Not one interpreter.** Running one language everywhere is out of scope (see
  `kernel-state-sharing.md` for the C-ABI cost that path carries).
- **Not moving `payload` into `ferrocad_shell_doc`.** `payload` is the protocol's
  response; `shell_doc` is a host-side document backend that depends on the stage. Moving
  it would point the doorway at the shell, which is the direction this layout exists to
  avoid.

## 7. Open questions

- **Verb declaration.** Whether a namespace returns its verb set (names + read/write) or
  the router keeps a static table. The former keeps `is_write` honest as verbs are added.
- **Handle lifetime.** The table has no eviction; `release` exists and the shared
  wrapper should call it. A cap for read-only bundles is a host policy, not a router one.
- **`Part.call` after the router.** Drop it once `python/Part` uses `ferrocad.dispatch`,
  or keep it as the documented alias for the geometry half?
- **Schema source of truth.** Rust descriptors (compile-time, no drift) versus a dumped
  JSON file (language-agnostic, checkable). Godot dumps; `ferrocad_shell_api::catalog`
  already generates `catalog.json`, so a dump is the established pattern here.
