# Task — one script doorway for four runtimes

Status: closed design record (2026-12-01). Steps A–D landed; the doorway is in the tree
and covered by CI. Design authority:
[`../../../developer/architecture/script-api.md`](../../../developer/architecture/script-api.md)
— read that for the current architecture, this for the decisions and their evidence.

Companion to [`python-api.md`](../../../developer/architecture/python-api.md) (the Python
surface and its shared classes), [`host-backends.md`](host-backends.md) (the seam that
preceded it), [`../../../developer/architecture/host-backends.md`](../../../developer/architecture/host-backends.md)
(the host model) and [`../../../developer/architecture.md`](../../../developer/architecture.md)
(the crate map).

## 0. Decisions

The short version. §5 records what each landed as; §6 keeps the deferrals.

| # | Decision | Why |
| --- | --- | --- |
| **D1** | **One doorway**, `ferrocad_doc_api`, for every non-Rust runtime — CPython, RustPython, browser JS and Wasm addons. A bridge marshals interpreter values; it never interprets a verb. | Four hand-written surfaces drift. The document semantics must be one implementation. |
| **D2** | **The doorway routes namespaces.** `"doc"` is served by the doorway; a module registers its own (`ferrocad_part` registers `"part"`). The dependency points from the module to the doorway. | The doorway stays kernel-free, and a kernel-free edition composes the same doorway. |
| **D3** | **A value entry point with a text default.** `DocumentApi::dispatch(Value) -> Value` defaults over `call(&str) -> String`; `DocApi` overrides it. The JS kernel installs both. | A Python or JS caller should not stringify a request for Rust to parse again; the text path stays for hosts that only have it. |
| **D4** | **The protocol vocabulary is a leaf.** `DocumentApi`, `PROTOCOL_VERSION`, `DocumentEvent` and `DocumentEventSink` live in `ferrocad_protocol`; `ferrocad_shell_api` re-exports it. | The doorway implemented a trait and named two events but pulled the stage, the scene graph and the geometry seam to do it. |
| **D5** | **The schema is Rust descriptors, dumped to JSON.** Each namespace owns a `NamespaceSpec`; `cargo run -p <crate> --example schema` writes `contracts/script-api/<ns>.json`. | The description is compiled in, so a test can compare it to the dispatch; the dump is checked in, so a language tool can read it without a Rust build. |
| **D6** | **Generation is `tools/script_api.py`.** It reads the dumps and writes the manifest and the JS facade; CI runs `--check`. Python `.pyi` is deferred. | It matches every other generated-doc gate (`api_docs.py`, `mods_pack.py`) and needs no kernel. |
| **D7** | **No typed `ApiValue`.** The wire is `serde_json::Value` plus `$` tags (`vector`, `placement`, `object`, `quantity`, `shape`). | A parallel value type is a conversion layer before anything needs it; validation, if it comes, belongs at the boundary. |
| **D8** | **Typed `ops` stays in `ferrocad_core`; JSON coercion lives in the doorway.** `ferrocad_doc_api::value` owns `value_to_property`/`property_to_value`; core's `set_property_text` stays JSON-free and a string write delegates to it. | `ferrocad_py` shares the typed mutations without pulling the shell/graphics seam, and core stays a pure document engine. |
| **D9** | **The handle table lives in the doorway** (`ferrocad_doc_api::handles`), with opaque `ExtensionValue` entries. | Core stores the value but needs no process-wide table; the doorway is the only consumer and already names the JSON handle. |
| **D10** | **`payload` stays in the doorway**, not `ferrocad_shell_doc`. | `payload` is the protocol's response; `shell_doc` is a host backend that depends on the stage. |
| **D11** | **`Part.call` remains** the geometry alias over the `"part"` namespace. | It reads better in a workbench and forces the namespace, so it cannot reach a guarded document verb. |
| **D12** | **Keep the crate name `ferrocad_doc_api`.** Rename to `ferrocad_api` only when a second domain routes through it. | Renaming now is churn; the router already makes the name slightly narrow. |

## 1. Why

Four runtimes cross the same boundary, and each used to cross it its own way:

| Runtime | Bridge crate | Values | What it spoke before |
| --- | --- | --- | --- |
| CPython | `ferrocad_py` | `Bound<'_, PyAny>` | `ferrocad.call`, plus hand-written `Document`/`DocumentObject` |
| RustPython | `ferrocad_shell_pywasm` | `PyObjectRef` | the same doorway, plus its own hand-written classes |
| Browser JS | `ferrocad_shell_js`, `ferrocad_shell_web` | `JsValue` | `ferrocad.call(json) -> json` only |
| Wasm addon | `ferrocad_shell_wasm` | JSON bytes | `DocumentApi`, wrapped read-only |

The duplication was three-axis:

- **classes** — `Document`, `DocumentObject` and `Part.Shape` were written once per
  interpreter (`native.rs`, `native_shapes.rs`, `ferrocad_part_py`);
- **plumbing** — Python serialized every request to text until `ferrocad.dispatch`; JS
  had only the text path, and `mods/Explode.js` parsed placement *text*;
- **policy** — the read-only rule lived in `is_write`, which knew only the document
  verbs, so `Part.call` had no equivalent.

The Python half has a fix JS cannot share: the classes are Python source, so one
implementation runs on both interpreters. JS has no such option, which is why it needs a
different answer — generation from one schema. That split is why this record and
[`../../tasks/python-api.md`](../../tasks/python-api.md) are separate: this one is the
doorway both halves stand on; that one is the Python surface.

## 2. The router

A request names its namespace:

```text
{"call": "document"}                            -> the document verbs ("doc")
{"namespace": "part", "call": "makeBox", ...}   -> ferrocad_part::geometry
```

- Without a `namespace`, a request means `"doc"`, so every request written before the
  router existed keeps its meaning.
- An unknown namespace is refused with the known names in the message.
- The envelope, the version and the refusal shape are the doorway's, not the
  namespace's. A namespace answers a value or an error and announces no document
  events; a verb that edits the document belongs to `"doc"`.
- A handler declares its verbs and whether each writes. `namespace::is_write` answers
  for both namespaces, and the browser's read-only guard asks it. Geometry verbs are
  declared non-writing: they park a handle, they do not touch a document.
- `Part.call(request)` is the alias. It forces `"namespace": "part"` and goes through the
  same `DocApi`, so it cannot reach a document verb on a host that guards those.

The contract asserts the three entry points agree: `Part.call`, `ferrocad.call` with a
namespace, and `ferrocad.dispatch` with the same request answer the same volume
(`contracts/python-api/part_api.py`).

## 3. Values

`dispatch` takes and returns `serde_json::Value`; `call` is the same request as text. The
JS kernel carries both, and its `JsValue <-> serde_json::Value` converter lives next to
the interpreter type in `ferrocad_shell_js`'s wasm page:

- booleans before numbers, strings before arrays, arrays before plain objects;
- an integral number becomes a JSON integer, so a shape handle's `id` still satisfies
  the Rust side's `u64`;
- a value JSON cannot carry is refused in the envelope rather than thrown.

A handle is `{"$": "shape", "id": N}`, parked in `ferrocad_doc_api::handles` and read
back by `volume`, `boundBox`, `tessellate` and `release`. A shape the kernel rebuilt is a
new identity and reads `null`, which is what it answered before handles existed.

## 4. Alternatives considered

- **A typed `ApiValue` enum at the doorway.** Rejected for now (D7). It would add a
  conversion layer between every bridge and every verb before any code needs one. If
  schema validation arrives, it belongs at the boundary, not in the document model.
- **Per-runtime JSON surfaces.** Rejected (D1). This is the drift the note exists to
  remove; two surfaces mean two sets of verbs, refusals and write policy.
- **Putting the schema in the doorway** so it could name `"part"` itself. Rejected (D2,
  D5). It would make `ferrocad_doc_api` depend on the module and break the kernel-free
  edition. The schema types live in the doorway; each namespace owns its description.
- **`xtask api-gen`.** Considered and replaced by `tools/script_api.py` (D6). Running
  the dumps needs the crates (and `ferrocad_part` pulls OCCT as a dev-dependency), while
  the other generated-doc gates are Python tools with `--check`. Keeping generation in
  `tools/` also keeps `xtask` free of workspace crates.
- **Generating the Python classes or `.pyi` now.** Rejected (D6). The Python classes are
  shared source and `tools/api_docs.py` already reads them; a wire-path stub would
  describe a module nobody imports and duplicate a description that exists.
- **One interpreter everywhere.** Out of scope; see
  [`kernel-state-sharing.md`](kernel-state-sharing.md) for the C-ABI cost.

## 5. As-built

- **A — the router.** `ferrocad_doc_api::namespace` is a process-wide table of
  `NamespaceHandler`s; `ferrocad_part::geometry` registers `"part"`. Per-namespace
  `is_write`, and `Part.call` as the alias. `crates/ferrocad_doc_api/tests/router.rs`
  covers dispatch, refusal and policy; `contracts/python-api/part_api.py` proves the
  three entry points agree.
- **B — the value path.** `DocumentApi::dispatch` has a text default and `DocApi`
  overrides it. The JS kernel installs `window.ferrocad.call` and `.dispatch`
  (`crates/ferrocad_shell_js/tests/page.rs`); `mods/Explode` and `mods/Fasteners` use
  `dispatch` when the page has it and fall back to `call` + `JSON.parse`. The QuickJS
  page still installs the text form only.
- **C — the protocol leaf.** `ferrocad_doc_api` depends on `ferrocad_core` +
  `serde_json` + `ferrocad_protocol` only; `ferrocad_shell_api` re-exports it so every
  host path is unchanged. The edition contract shows the payoff: `ferrocad_py`'s closure
  fell from 12 to 9 crates, dropping `ferrocad_shell_api`, `ferrocad_stage`,
  `ferrocad_geom`, `ferrocad_curves` and `ferrocad_lineage`.
- **D — the schema and generation.** `ferrocad_doc_api::schema::doc()` and
  `ferrocad_part::schema::part()` describe the verbs. A test in each crate fails when the
  dump (`contracts/script-api/<ns>.json`) is stale, and another fails when the schema and
  the dispatch/handler name different verbs. `tools/script_api.py` writes
  `contracts/python-api-manifest.json` (an index of the dumps) and, on demand with
  `--facades`, the JS facade; CI runs its `--check` beside `api_docs.py --check`. Growing `"part"` from six verbs to one hundred
  needed no change to the generator: the JS facade and the manifest gained the new verbs
  on the next run. Every `"part"` verb is now one `verb_group!` declaration
  (`primitives`, `constructors`, `curves`, `solids`, `booleans`, `transforms`, `reads`,
  `evaluate`, `shapes`, `faces`, `geomops`, `massprops`, `elements`, `handles`), and the
  `"doc"` verbs use `verb_group_events!` in `doc_groups.rs`; both macros live in
  `ferrocad_doc_api::verbs`. `Geometry::verbs()`/the part refusal and the doc refusal
  derive from their schemas, so a verb's name and write flag live once. The manifest is
  an index of the dumps, and the JS facade is generated with `--facades` and is not
  committed.

## 6. Deferrals and open questions

- **Verb declaration.** The trait returns a `'static` verb list today, which keeps
  `is_write` honest as verbs are added but cannot be built dynamically. A schema that
  wants an owned list is the moment to change the signature.
- **Handle lifetime.** The table has no eviction; `release` exists and the shared
  wrapper should call it. A cap for read-only bundles is a host policy, not a router one.
- **The shape tag.** `ferrocad_doc_api::handles` stores an `ExtensionValue` whose
  `type_name()` is the tag (`Part::PropertyPartShape`), and `ExtensionData::shape_type`
  supplies the topological kind. The handle now carries `shapeType`, so the facade picks
  the topology class without a second call; a Mesh namespace can reuse the same table.
- **QuickJS.** Its page installs the text form only; its `JsValue` converter is the
  remaining work if the desktop JS host grows a real workbench.
- **Python `.pyi`.** Worth generating when `python/Part/` is a real module over the
  `"part"` namespace; before that it would describe a shim.
- **The rename.** `ferrocad_api` once a second domain (for example a mesh namespace)
  routes through the doorway.

## 7. Destination

The doorway should end with each verb written once:

- a verb is a declaration in a `verb_group!` (name, summary, args, result, writes,
  handler), and the macro emits both its schema entry and its dispatch arm;
- a namespace concatenates its groups' `SPECS` and dispatches their `handle`, so a new
  group is one file plus one line in each of those two places;
- the handler's verb list and the unknown-call refusal come from the schema, so the
  name and the write flag live once;
- the schema is generated and the language facades are outputs of it; the committed
  JSON is a cache for the generator, not a second source.

Both namespaces are group-based: `"part"` is seven value groups, `"doc"` is one event
group (`verb_group_events!`), and each schema, handler verb list and refusal derives
from the declarations. The manifest is an index rather than an embedded copy of the
dumps (the JS facade is generated on demand and ignored by git). The remaining question
is whether the shipped JS facade stays per-verb or becomes a schema-driven proxy over
`ferrocad.dispatch` for a much larger surface.
