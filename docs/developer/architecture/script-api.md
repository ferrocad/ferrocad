# The script API: one doorway, four runtimes

Status: **the four steps landed**. A (the namespace router), B (the JS value path), C
(the `ferrocad_protocol` leaf) and D (the schema and generation) are in the tree. The
remaining work is the surface itself — the shared `Part` class and the Python adoption
in `python-api.md` — not the doorway. Nothing here is implemented unless it is marked
*exists*. This
note supersedes the cross-runtime parts of [`python-api.md`](python-api.md) §6; that page
remains the record of what landed for Python and of the shared-class migration.

## 1. The problem

Four runtimes cross the same boundary, and each one has its own way of crossing it:

| Runtime | Bridge crate | Values | What it speaks today |
| --- | --- | --- | --- |
| CPython | `ferrocad_py` | `Bound<'_, PyAny>` | `ferrocad.call` / `dispatch`, plus hand-written `Document`/`DocumentObject` |
| RustPython | `ferrocad_shell_pywasm` | `PyObjectRef` | the same doorways, plus its own hand-written classes |
| Browser JS | `ferrocad_shell_js`, `ferrocad_shell_web` | `JsValue` | `ferrocad.call(json)` and `ferrocad.dispatch(value)` |
| Wasm addon | `ferrocad_shell_wasm` | JSON bytes | `DocumentApi`, wrapped read-only |

The duplication is therefore three-axis, not one:

- **classes** — `Document`, `DocumentObject` and `Part.Shape` are written once per
  interpreter in Rust (`native.rs`, `native_shapes.rs`, `ferrocad_part_py`);
- **plumbing** — Python had `json.dumps`/`json.loads` on every call until
  `ferrocad.dispatch`; JS kept the string form as its only path until step B, and the
  shipped addons now prefer `dispatch` where the page installs it;
- **policy** — the read-only rule lives in `is_write`, which knows only the document
  verbs, so `Part.call` has no equivalent.

The Python half has a fix that JS cannot share: the classes are Python source
(`python/FreeCAD`, and the `Part` class to come), so one implementation runs on both
interpreters. JS has no such option, which is why it needs a different answer:
generation from one schema.

## 2. The layers

```text
Layer 4  Language facades
         python/FreeCAD                    shared source, both Pythons (exists)
         python/Part                       shared source, to come (python-api.md item 8)
         js/ferrocad                       generated from the schema (exists, 4.4)
Layer 3  Runtime bridges (per engine)
         ferrocad_py | shell_pywasm | shell_js | shell_wasm
         one job: interpreter value  <->  the protocol value, plus the typed hooks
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
- **`ferrocad_protocol`** — the leaf both the doorway and the hosts share: the
  `DocumentApi` trait, `PROTOCOL_VERSION`, `DocumentEvent`/`DocumentEventSink`. It
  depends on `serde_json` and nothing else in the workspace. `ferrocad_shell_api`
  re-exports it, so every existing `ferrocad_shell_api::…` path still resolves.
- **`ferrocad_doc_api`** — the document doorway: `document`, `names`, `object`,
  `properties`, `get`, `create`, `set`, `declare`, `delete`, `recompute`, each with an
  optional `document` selector; `call` (text) and `dispatch`/`handle` (values) share one
  implementation; `payload` is the protocol's response shape. It also *routes*: a module
  registers a namespace (`ferrocad_part` registers `"part"`) and a request's `namespace`
  selects it (§4.2).
- **`ferrocad_part::geometry`** — the geometry doorway: `makeBox`, `makeCylinder`,
  `volume`, `boundBox`, `tessellate`, `release`, reached as `Part.call` from both
  Python bindings. A handle is `{"$": "shape", "id": N}`, and `ops` accepts it as a
  property value (item 7 of `python-api.md`).
- **Python** — `FreeCAD._shared` (Document/DocumentObject over the doorway) and two
  cross-engine contracts (`object_api.py`, `part_api.py`) run on both interpreters.
- **JS** — `ferrocad.call(json)` and `ferrocad.dispatch(value)`; the page installs both,
  and the shipped addons use `dispatch` when it is there (§4.3).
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

*Exists* (`ferrocad_doc_api::namespace`). It is a process-wide table of
`NamespaceHandler`s: the doorway serves `"doc"` itself, and a module registers its own
name at startup (`ferrocad_part::register` registers `"part"`). The edge points from the
module to the doorway, so the doorway never names a kernel and a kernel-free edition
composes the same doorway.

- A request names its namespace: `{"namespace": "part", "call": "makeBox", …}`. Without
  one it means `"doc"`, so every earlier request is unchanged.
- The envelope, the version and the refusal shape are the doorway's. A namespace returns
  a value or an error and announces no document events; a verb that edits the document
  belongs to `"doc"`.
- A handler declares its verbs and whether each writes. `namespace::is_write` answers for
  both namespaces and the browser's read-only guard now asks it. Geometry verbs are
  declared non-writing — they park a handle, they do not touch a document.
- `Part.call(request)` is the alias: it forces `"namespace": "part"` and goes through the
  same `DocApi`, so it cannot reach a document verb on a host that guards those.
- An unknown namespace is refused with the known names in the message.

The contract asserts the three entry points agree: `Part.call`, `ferrocad.call` with a
namespace, and `ferrocad.dispatch` with the same request answer the same volume.

### 4.3 The JS value path

*Exists.* `DocumentApi` gained a value form with a text default, so a host that holds a
trait object gets it too; `DocApi` overrides it to skip the text. The JS kernel carries
both: `window.ferrocad.call(request)` (text) and
`window.ferrocad.dispatch(request) -> response` (a value).

The `JsValue <-> serde_json::Value` converter lives in `ferrocad_shell_js`'s wasm page,
next to the interpreter type: booleans before numbers, strings before arrays, arrays
before plain objects, and an integral number becomes a JSON integer so a shape handle's
`id` still satisfies the Rust side's `u64`. A value JSON cannot carry is refused in the
envelope rather than thrown.

The shipped addons (`mods/Explode`, `mods/Fasteners`) call `dispatch` when the page has
it and fall back to `call` + `JSON.parse`, so the loader is the only thing that decides.
The QuickJS engine page still installs the text form only; its addons are a spike, and
its converter is the remaining work if the desktop JS host grows a real workbench.

### 4.4 The schema and generation

*Exists.* Each namespace describes itself with data, next to its implementation:
`ferrocad_doc_api::schema::doc()` is the document's verbs and `ferrocad_part::schema::part()`
the geometry verbs. The types (`NamespaceSpec`, `VerbSpec`, `ArgSpec`, `Kind`) live in
`ferrocad_doc_api`, because it is the one crate both the document and a module can name;
Part builds its own description with them and the doorway never learns what a shape is.

A description is **Rust descriptors, dumped to JSON** — the same pattern as
`ferrocad_shell_api::catalog` → `catalog.json`, not a hand-maintained JSON file:

- `cargo run -p <crate> --example schema > contracts/script-api/<ns>.json` dumps it;
- a Rust test in each crate fails when the checked-in dump is stale, and another test
  fails when the schema and the dispatch/handler name different verbs, so the schema
  cannot drift from behaviour (the one risk a bare JSON file carries).

`tools/script_api.py` reads those two files and writes the derived artifacts:

- `contracts/python-api-manifest.json` — the manifest `python-api.md` item 12 proposes;
  the schema *is* the manifest rather than a second description of it;
- `js/ferrocad/index.js` and `index.d.ts` — a thin facade over `ferrocad.dispatch`, so a
  JS addon writes `Part.makeBox(10, 10, 10)` or `doc.set("Box", "Length", 40)` instead
  of spelling request objects, with argument names, optionality and kinds typed.

`python3 tools/script_api.py --check` runs in CI beside `api_docs.py --check`. Python
`.pyi` stubs are deliberately **not** generated yet: the Python *classes* are shared
source (`FreeCAD._shared`) and `tools/api_docs.py` already reads them as the Python gate,
so a wire-path stub would duplicate a description that exists and describe a module
nobody imports. It becomes worthwhile when `python/Part/` lands (item 8) and there is a
real module to type.

A schema describes signatures, not behaviour. Kernel logic stays behind the verbs, so a
generated facade cannot drift from the implementation — only from the signature, which
is what the Rust tests and the generated check cover.

## 5. The order

| Step | Work | State | Acceptance |
| --- | --- | --- | --- |
| **A** | Router + `"part"` namespace + per-namespace policy | done | `part_api.py` proves `Part.call`, `ferrocad.call(namespace)` and `ferrocad.dispatch(namespace)` agree; `doc_api/tests/router.rs` covers dispatch, refusal and policy; editions unchanged |
| **B** | `ferrocad.dispatch` in `ferrocad_shell_js` (and the page shim) | done | `DocumentApi::dispatch` (default over `call`) has its own test; the JS kernel wires it (`shell_js/tests/page.rs`); the shipped addons use it when present; the existing `call` path still works |
| **C** | move `DocumentApi`/`DocumentEvent` into a leaf `ferrocad_protocol` crate | done | `ferrocad_doc_api` depends on `ferrocad_core` + `serde_json` + `ferrocad_protocol`; `ferrocad_shell_api` re-exports the leaf so no host path changed; `ferrocad_py`'s edition closure drops `ferrocad_shell_api`, `ferrocad_stage`, `ferrocad_geom`, `ferrocad_curves` and `ferrocad_lineage` (12 → 9 crates) |
| **D** | Schema descriptors + `tools/script_api.py` generation | done | each namespace dumps `contracts/script-api/<ns>.json`, gated by a Rust test; `contracts/python-api-manifest.json` and `js/ferrocad/*` are generated and checked in CI by `tools/script_api.py --check` (Python `.pyi` deferred, see 4.4) |

A was behaviour-preserving and is the prerequisite for B and D; B adds the value path
without removing the text one, so no addon breaks. C turned out to be more than compile
hygiene: `DocumentApi` and `DocumentEvent` are used by `shell_js`, `shell_wasm`,
`shell_python`, `shell_web` and two addon tests, so they moved to a leaf both
`shell_api` and `doc_api` can depend on — not into `doc_api`, which would invert the
edge. Before C the doorway reached `ferrocad_shell_api`, which drags the stage, the
Inventor scene graph and the geometry seam; `ferrocad_py` inherited all of it. After C
the doorway depends on the leaf alone, and the edition contract shows the result:
`ferrocad_py`'s closure fell from 12 to 9 crates. Re-exporting the leaf from
`shell_api` keeps every host path (`ferrocad_shell_api::DocumentApi`, `::events`) stable,
so the move needed no edits outside the three crates that own it.

## 6. What this does not do

- **Not inverting the seam now.** `ferrocad_py` already depends on `ferrocad_doc_api`;
  step C made the doorway reach only `ferrocad_protocol`, so `ferrocad_py` no longer
  inherits `ferrocad_shell_api` (and through it the stage, Inventor and the geometry
  seam). `ferrocad_shell_api` is still pure (types, stage, inventor, geom — no gpui, no
  GPU, no kernel), so the edition rules never forbade the old edge; the gain was a
  smaller closure and less to compile (12 → 9 crates), not a new capability.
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

- **Verb declaration.** The trait returns a `'static` verb list today, which keeps
  `is_write` honest as verbs are added but cannot be built dynamically. A schema may want
  the list to be owned; that is the moment to change the signature.
- **Handle lifetime.** The table has no eviction; `release` exists and the shared
  wrapper should call it. A cap for read-only bundles is a host policy, not a router one.
- **`Part.call` after the router.** It is the namespace alias now. Keep it as the
  documented geometry entry (`Part.call` reads better in a workbench than a namespace
  field), or drop it once `python/Part` calls `ferrocad.dispatch`?
- ~~**Schema source of truth.**~~ Decided: **Rust descriptors, dumped to JSON.** The
  descriptors are compiled in (so a test can compare them to the dispatch), and the dump
  is checked in (so a language tool can read it without a Rust build). This is the
  `ferrocad_shell_api::catalog` → `catalog.json` pattern, applied to the verbs.
- **When Python `.pyi` generation earns its keep.** When `python/Part/` exists as a real
  module over the `"part"` namespace, generating its stub from `contracts/script-api/part.json`
  becomes a genuine second gate; before that it would describe a shim.
