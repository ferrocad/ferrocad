# Hosts and backends: one shell, one contract, four runtimes

Status: implemented (2026-11-06). The shell/backend split, the `ScriptHost` seam, the
file verbs and all four runtime configurations are in the tree and covered by CI —
including the native one, which since S9 is the *same composition* as the two browser
ones (`DocumentBackend` + a `ScriptHost`), not a second `AppBackend`. The browser
installs all four through one switch (`ferrocad_shell_web`, `?runtime=plain|pywasm|js`).
Task record: [`host-backends.md`](../../project/record/tasks/host-backends.md) — the
plan that delivered them, kept for its stage history and its `file:line` evidence.

Companion to [`../architecture.md`](../architecture.md) (the crate map and the
dependency rules), [`mod-events.md`](../../project/tasks/mod-events.md) (the mod-facing
event contract, still open), [`repackaging.md`](repackaging.md) (the shell-library and
edition shape) and [`property-types.md`](property-types.md) (the property registry).

## 1. The model

Three things are regularly confused, so they are separated here:

- A **host** owns the process entry point, the window and the platform. It picks a
  backend and a `FilePicker`, then boots the shell.
- A **backend** owns a document and, optionally, an interpreter. It is named by the
  **runtime it embeds**, never by the platform it happens to run on.
- The **shell** (`ferrocad_shell_core`) owns the UI — chrome, panels, viewport,
  `DisplaySync`, the file verbs — and knows only the traits.

Platform is therefore a property of the host, and the document API is identical
everywhere. That is what lets the browser and a desktop edition install the *same*
`DocumentBackend`.

![The four layers: the hosts (native desktop, browser wasm) that own the entry point,
window and FilePicker; the seam (`ferrocad_shell_core` over `AppBackend` plus an
optional `ScriptHost`); one `DocumentBackend` composed with one `ScriptHost` per
runtime (CPython, RustPython, JS, or none); and the shared
`ferrocad_core`/`ferrocad_part` engine, which the JS half and wasm addons reach
through `ferrocad_doc_api`'s JSON API](../images/host-backends.svg)

The two browser configurations differ in **who runs the user's code**, not in what the
shell sees. Both are `DocumentBackend` plus a script half —
`with_script_host(Box::new(JsScriptHost))` and
`…(Box::new(PywasmScriptHost::live()?))` — and neither reimplements a document. The
browser host does not choose either by hand: `ferrocad_shell_web` does, from the page's
query string.

Crates today:

| Role | Crate | Notes |
| --- | --- | --- |
| Contract | `ferrocad_shell_api` | `AppBackend`, `ScriptHost`, and every view model |
| Document document API | `ferrocad_doc_api` | the JSON calls a JS/wasm addon shares; core-only |
| UI shell | `ferrocad_shell_core` | platform-neutral GPUI; no engine, no interpreter |
| Document half | `ferrocad_shell_doc` | `DocumentBackend` — graph, properties, undo, `.FCStd`, stage; kernel-free |
| Part engine | `ferrocad_shell_rust` | `PartEngine` (a `DocumentEngine`); desktop *or* wasm |
| Backend · CPython | `ferrocad_shell_python` | `DocumentBackend` (+ `PartEngine` with `part`) + `PythonScriptHost`; the crate is host **and** script half |
| Backend · JS modules | `ferrocad_shell_js` | `JsScriptHost`; wasm only |
| Backend · wasm Python | `ferrocad_shell_pywasm` | `PywasmScriptHost`; RustPython |
| Browser assembly | `ferrocad_shell_web` | the runtime switch: `?runtime=plain\|pywasm\|js` |
| Host · browser | `ferrocad_web_gpui` | `cdylib`, page bridge, a pure host |
| Host · native | `ferrocad_shell_python` | `run`/`run_with`/`check_init`; the edition binaries add `--render`/`--check-init` |

The crate is named for the runtime it embeds, not for the fact that it is also a
host: `ferrocad_shell_python` boots CPython *and* exports `run`/`run_with`/`check_init`.
It was `ferrocad_shell_gpui` until the four backends had landed, when the column names
wanted to read as a set. If a pure-Rust desktop edition ever needs to link no CPython,
the **host** half moves out rather than the backend being renamed again — a host takes
a platform name, and `ferrocad_shell_native` is the obvious candidate.

## 2. The seam

Two traits, both in `ferrocad_shell_api::app`, both all-`&self`:

```rust
pub trait AppBackend {
    // boot, document, properties, stage, view, selection, commands, dialogs,
    // manipulators — the document half
    fn script_host(&self) -> Option<&dyn ScriptHost> { None }
}

pub trait ScriptHost {
    fn evaluate(&self, code: &str) -> Result<EvalResult, String>;
    fn load_workbenches(&self) -> Result<WorkbenchReport, String>;
    fn load_workbench_pack(&self, pack: &str) -> Result<WorkbenchReport, String> { … }
    fn tool(&self, name: &str) -> Result<Box<dyn Tool>, String>;
    fn tool_command(&self, name: &str, verb: &str) -> bool;
    fn inventor_scene(&self) -> Result<Scene, String>;
    fn event_listener(&self) -> Box<dyn EventListener>;
    fn commands(&self) -> Vec<CommandInfo> { Vec::new() }
    fn run_command(&self, id: &str) -> Option<CommandOutcome> { None }
    // boot and paths: bootstrap, open_startup_document, hello, open_path, save_path
    // inside the document: stage_meshes, apply_interaction, add_datum_plane
    // script-owned nodes: extra_tree_nodes, extra_properties, set_extra_property
    // mirrors: on_selection_changed, take_selection_requests, on_view_state_changed
    // providers, dialogs, the GPU preference, manipulators, the appearance preset
}
```

Rules that keep the split honest:

- The scripting methods stay on `AppBackend` **defaulted and forwarding** through
  `script_host()`, so a document-only backend reports "scripting is not available in
  this build" and every existing call site is unchanged.
- Workbenches arrive by one of two paths, both behind the same trait. `load_workbenches`
  **scans a filesystem**; `load_workbench_pack` takes **one fetched pack document**
  (`{name, version, files}` as `tools/mods_pack.py` writes it) and the script half
  flattens `files` to the same entries, so a pack and a tree cannot run different scripts
  or report differently about the same one. The default loads nothing — the honest answer
  from a half with no data loader (a JS surface) — and `HostChain` forwards both to the
  primary. This is what the browser uses: it has no `mods/` tree but it can `fetch`.
- `script_host()` is `None` for a backend with no interpreter. `DocumentBackend` returns
  `None` unless a host composed one in with `with_script_host`.
- `commands()`/`run_command()` let a script contribute verbs to the palette. The
  document's `commands()` starts from the catalogue, takes each catalogue row's live
  `enabled`/`checked` from the script row of the same id (`IsActive`/`IsChecked`), and
  appends the ids the catalogue does not list — the metadata stays the catalogue's.
  `run_command` follows `catalog::executor`: the four presentation verbs are the
  script's, the edits are the document's, and a non-catalogue id goes to the script when
  the registry lists it.
- The hooks that let a script **own part of a document answer** return `Option`:
  `None` means "not mine, answer it yourself". `DocumentBackend` asks them before its
  own answer for the five merged methods — `model_tree` (appends
  `extra_tree_nodes`), `properties`/`set_property` (the `Settings/*` namespace, which
  is not in the document at all), `dialog_accept`/`dialog_cancel` (tokens it did not
  mint). That ordering is what keeps `Settings/Grid` resolvable without turning every
  property read into an interpreter round-trip.
- The provider registry is merged **per feature** across the hosts. `HostChain` lists
  one entry per feature, each backend once (the first host's label and command win a
  duplicate such as `axis`/`ferrocad`), and exactly one active backend. `set_provider`
  routes to the host that lists `(feature, backend)`; `refresh_providers`, the grid/axis
  summaries and `provider_skin` ask the host that owns the active backend; and a switch a
  host performs inside its own command or dialog callback is folded back in by comparing
  its registry before and after the call. Without the merge a JS page's provider was only
  visible when that half was primary (`--script-host=js`), never beside Python.
- **`Settings/<Feature>` is composition-wide too.** The chain builds the node's provider
  selector over every host's backends and keeps the active backend's rows: the owner's
  schema when it has one, else the provider's command (its settings dialog) as a runnable
  row. A schema write goes to the owner; the selector write is the chain's switch. A
  single-host composition keeps its own facade's rows unchanged.
- The `Settings` namespace is merged **per feature**, and a feature's owner is whoever
  has rows for it. A script half that lists `Settings/<feature>` owns that feature; the
  document half adds the grid card (`ferrocad_shell_doc::grid_settings`) to whatever
  root exists when no one listed it, and builds the root when there is none. Both halves
  use the same test — "do I have rows for this node?" — so a node the pane renders is a
  node whose edits land in the same place. That is why `?runtime=plain` and
  `?runtime=js` have a grid card at all: neither host implements `Settings/*`. A
  `Settings/<Feature>` node with no registered provider (a desktop `--addons` set
  without that mod) is nobody's script answer, not an empty one, so the grid card fills
  in there too.
- Three capabilities stayed with the script half *inside* the document: `stage_meshes`
  (the edition's display hook — `DisplayMode`, a datum plane's glass card, the toy
  edition's non-OCCT meshes), `apply_interaction` (a manipulator commit: the edition's
  provider owns the edit and its undo label) and `add_datum_plane`. Each answers first;
  the document half keeps its own arms as the fallback — the generic
  `transform`/`apply`, and since B12 Part's `dress_up`/`push_pull`, which create the
  `Part::Fillet`/`Chamfer` or the extrusion and boolean itself. That is what makes both
  drag-to-move and push/pull work in `?runtime=plain`, in the browser, and in an app
  that loads no edition mod.
- `inventor_scene` and `event_listener` live on `ScriptHost` because they are scripting
  capabilities, not rendering paths. They are the compatibility route for workbenches
  that build their own Coin scene (`ActiveView.getSceneGraph().addChild(...)`, dispatch
  through `SoEventCallback`), and a document-only backend gets the no-op listener.

### Who owns a Gui verb

The split follows FreeCAD's own two applications, and this is the rule the
[`backend-parity`](../../project/record/tasks/backend-parity.md) work is closing toward:

| layer | seam | owns |
| --- | --- | --- |
| App | `AppBackend` | documents, objects, property rows, meshes, edits, undo history, visibility, the selection mirror |
| Gui | `ScriptHost` | the command registry and execution, `Settings/*`, providers and their claims, dialogs, tools, the scene and event listener, view state |
| chrome | `ferrocad_shell_core` | window, tree, panes, viewport |
| fallback | the Rust arms | Gui verbs **only** when no `ScriptHost` is installed (`?runtime=plain`) |

![The split drawn out: `ferrocad_shell_core` installs one `AppBackend` (the document
half, `DocumentBackend`) and an optional `ScriptHost` (the Gui half); underneath, a
"who runs what" table names the executor of each catalogue row; the bottom band is
the one `ferrocad_core` registry both halves read](../images/backend-ownership.svg)

The table in that figure is the same rule spelled out per command: the document owns
the edits and the history, the script owns the Gui policy (which workplane, which grid
state) and the workbench's own ids, and `catalog::executor` is the single place that
says which of them answers a given id.

So a backend with a script half should not *implement* a Gui verb the script also
implements: it asks the script first and keeps its own arm for the plain runtime. B2
made the four presentation verbs (`App_ViewWorkplane`, the grid/axis/gizmo toggles) and
the live `enabled`/`checked` behind every catalogue row work that way, and B4 gave the
script's interaction providers the manipulator commits (the generic transform
included). `ScriptHost::claims` is the opt-in a mod uses to take over a document-owned
command id; the composition's API is asserted in
`crates/ferrocad_parametric/tests/composition_surface.rs`.

## 3. The file verbs belong to the host

`App_Open`/`App_Save` are the shell's on every platform. The host installs a
`ferrocad_shell_core::files::FilePicker`; the shell prompts, then hands the result to
the backend, and only a *path* result reaches `open_path`/`save_path`. Those two ask
`ScriptHost` first: the formats are the app's (`.FCStd`, the native `.ferrocad`) and
`saveAs` is what records the name a later save returns to. A host with no filesystem
of its own (the browser's JS half) declines, and the backend's byte path answers.

- `NativeFilePicker` — GPUI's `prompt_for_paths`/`prompt_for_new_path`, which is the
  xdg desktop portal on Linux, plus plain `std::fs`.
- `WebFilePicker` — delegates to the page's `<input>` and download; `ferrocad_open`
  re-enters through `Shell::open_document` when the bytes arrive.

A backend therefore carries no file hooks and no platform knowledge.

## 4. The four configurations

![The four runtime configurations behind one shell: DocumentBackend alone (no
runtime), DocumentBackend + PythonScriptHost (embedded CPython, native), DocumentBackend
+ JsScriptHost (wasm modules) and DocumentBackend + PywasmScriptHost (wasm Python), all
on one `AppBackend`/`ScriptHost` seam; the browser picks among the wasm ones, and
none, through `?runtime=`](../images/host-backends-columns.svg)

### Rust, no runtime

`ferrocad_shell_doc::DocumentBackend` owns a real `ferrocad_core::Document`; with
`ferrocad_shell_rust::PartEngine` it tessellates through `ferrocad_part`/OCCT, and
without it (the base app, the toy edition) it draws only what a script half meshes.
It implements `AppBackend` only — never
`ScriptHost` — so it is a viewer plus the document edits the shell itself performs.
Platform-neutral by rule: no gpui, no pyo3, no wasm-bindgen. Same crate in the browser
and on a desktop edition.

### Embedded CPython (native)

Since **S9** this is the same composition as the two browser ones:

```text
ferrocad_shell_doc::DocumentBackend              (document half)
      + ferrocad_shell_rust::PartEngine          (geometry, when `part` is on)
      + ferrocad_shell_python::PythonScriptHost  (script half)
      = the desktop backend
```

Both halves point at **one document** — the one in
`ferrocad_core::application::application()`, the registry `ferrocad_py` binds
`FreeCAD.ActiveDocument` to. `DocumentBackend` reaches it through `DocSource::SharedRegistry`,
which caches no handle (a script may open or close documents at run time) and always
releases the registry lock before locking a document. A re-open of an open name
replaces the contents *inside* the existing `Arc<Mutex<Document>>`, so a `PyDocument`
wrapper stays valid and undo history belongs to the document rather than to a copy.

Why the registry rather than a copy: the shell's `model_tree`, `properties`,
`set_property`, `commands` and stage now read and mutate that document **in Rust**,
while the same object is what a workbench sees as `FreeCAD.ActiveDocument`. Two copies
would have to be kept in step; one shared handle cannot drift. The JSON bridge
(`ferrocad_shell_python/src/python.rs`) is still there for everything the script owns —
the `Settings/*` nodes, the provider registry, commands a workbench registered, its
dialogs, the display hook, manipulators — which is the point of the split: a document
question does not pay for an interpreter round-trip. The tree is the one read that spans
both: it lists every document the registry holds (`Application::documents()`), marks the
active one, and switches with `FreeCAD.setActiveDocument` — so the tree, the console and
`ActiveDocument` always name the same document.

**The boot belongs to the script half.** `Shell::boot_with` asks `bootstrap()` before it
reads the model tree and before it loads a workbench, so `ScriptHost` gained
`bootstrap`, `open_startup_document`, `hello`, `open_path`, `save_path` and
`activate_document`. The document
half consults them first and builds its sample document only when the script declines
*and* the registry is empty — which is why `from_shared_registry()` deliberately builds
nothing.

**One core, linked.** Every harness that boots the composition registers the modules as
built-ins (`ferrocad_combined_py::register_builtins`, or `ferrocad_py` alone where no
kernel is needed), so the interpreter and the document half share one `ferrocad_core`
and therefore one registry. The retired `PythonAppBackend` existed for the opposite
case — a test binary importing `python/ferrocad.abi3.so`, which carries its own core —
and B5 of [`backend-parity`](../../project/record/tasks/backend-parity.md) removed it: the
shell suite now links `ferrocad_py` (`register_test_core`) and installs
`ferrocad_shell_python::engine()`. A linked host must never import the combined
extension over its built-in; the `Part`/`Mesh`/`MeshPart` shims and
`ferrocad_combined_py::install` both refuse that image. `application_id()` exists to
make a split visible; the composition tests run in
`ferrocad_parametric/tests/composition.rs` and `composition_surface.rs` for exactly
that reason.

### The geometry kernel: WIT by default

The **script** half is not the only half a host chooses. The OCCT kernel behind
`ferrocad_part` is selected separately, and the default is the WIT component (the
browser installs the same boundary through jco, see `ferrocad_shell_web`):

```text
--geometry-backend=wit     (default)  OCCT through the ferrocad:geometry WIT component
--geometry-backend=wasm               OCCT in the raw wasm guest (full surface)
--geometry-backend=native             OCCT linked into the process
FERROCAD_GEOMETRY_BACKEND             the same choice without a flag
FERROCAD_KERNEL_BACKEND               an alias for the same choice
```

`ferrocad_shell_rust::resolve_kernel` builds the kernel once and registers it through
`ferrocad_part::register` **before** the interpreter can (the Python `Part` binding
registers a kernel lazily on first use; `ferrocad_shell_python::backend::install_kernel`
wins that race at boot). One process, one kernel — the document tree and
`Part.makeBox` can never disagree about which OCCT produced a shape.

The WIT choice loads `ferrocad_geometry.component.wasm` through
`ferrocad_geom_wasm_host`; it exposes the product-shaped 28-check subset (an op
outside it answers `UnsupportedOperation`). When the component is absent it falls
back to the raw wasm choice, then native. The raw wasm choice loads
`ferrocad_occt_wasm.wasm` and its manifest through
`ferrocad_occt_wasm_host` (Wasmtime, in-process but sandboxed: a kernel trap is a
recoverable error, not a `SIGSEGV`). The pair is found, first match wins, in
`FERROCAD_KERNEL_DIR`, `FERROCAD_KERNEL_WASM`/`FERROCAD_KERNEL_MANIFEST`,
`target/kernel` (where `tools/package-kernel.sh` writes), and `kernel/` or
`lib/ferrocad/kernel/` beside the executable — so a development rebuild takes effect
without moving files, and an installer can ship the pair next to the binary.

The `wit` choice is the product-shaped boundary: it loads
`ferrocad_geometry.component.wasm` through `ferrocad_geom_wasm_host`, which
implements `GeometryBackend` over the component, and exposes `cancel()` through
Wasmtime epochs. It is found in `FERROCAD_GEOMETRY_COMPONENT`,
`FERROCAD_KERNEL_DIR`, `target/`, or beside the executable. The component's
`capabilities()` is masked to the WIT surface (`BOOLEANS`, `FILLET`,
`TESSELLATION`, `TOPOLOGY`; `CHAMFER` stays off because no WIT op exposes it),
and an unwired method keeps its `UnsupportedOperation` default. The sample
document's headless `--stl` export matches linked OCCT in triangle count, bounds,
area and volume; only last-bit vertex/normal values differ, from the wasm vs
native OCCT build.

Together the three flags make **five** runtime variants of the kernel: `native`
(desktop, linked), `wasm` on the desktop (Wasmtime `alloc`/`invoke`) and in the browser
(the same ABI over `postMessage`), and `wit` on the desktop (the `ferrocad:geometry`
component through `ferrocad_geom_wasm_host`) and in the browser (the same component; in
progress). The `wasm` variants are the ones the conformance suite measures at full
parity; the two `wit` variants expose the masked `capabilities()` subset above until
their WIT surface catches up.

**Falling back is not failing.** A build with `--no-default-features`, a run with no
artifact (a fresh checkout, a package that did not ship the kernel), or an artifact that
fails its SHA-256/ABI check all log one line and install linked OCCT instead. The log
line names which kernel answered, because that is the first question a geometry bug
asks.

**What this costs.** The wasm kernel is the same OCCT geometry — the shared conformance
suite asserts it op by op (over the guest it now reports **0 unsupported**, so every
`GeometryBackend` method is on the wire), and the desktop compositions (`--check-init`,
the box, dress-up and push/pull round trips, the two-script-half surface comparison) pass
over it. The wired families are the transforms and state reads, parameter ranges,
curve/surface queries, construction verbs (wires/faces/shells/solids and swept surfaces),
edit/offset/section/slice, the byte round-trips, `dist_to_shape`, tolerance/containment,
the B-spline family, the revolve/chamfer/remove/replace edits, the topology/history family
(the general fuse, mesh building and ancestor reads), the sweep edits and surface helpers
(`make_helix`, `make_thread`, `fillet_variable`, `make_face_on_surface`,
`make_face_on_band`, `continuity`), IGES export (`iges_bytes`) and hidden-line removal
(`reflect_lines`). HLR and IGES export need `ferrocad_occt_cxx` 0.4.6, which links
`TKHLR` and `TKDEIGES` into the wasm kernel.

Two caveats remain:

- **Operation history.** A boolean's `OpResult` carries an empty `History`, because
  lineage is not replayed across the doorway. Element names fall back to their positional
  self-names; a workflow that depends on lineage-tracked sub-element names should run
  `--geometry-backend=native`.
- **Direct native helpers.** The `Part` bindings that call `ferrocad_occt::part_ops`
  directly instead of the seam cannot downcast a wasm handle: the
  `Part.BSplineSurface` classes, `Part.ChFi2d` and `Part.ShapeFix` need native OCCT until
  their ops join the wire.

Two coverage notes: `split_shape` is gate-checked but not behaviourally asserted (the
`(tool, face)` pairing is awkward to build from the shared fixture); and
`from_iges_bytes` is native-only, covered by a native unit test — OCCT's
`IGESSelect_WorkLibrary` implements `ReadFile` but not `ReadStream` (STEP's does), so the
native backend stages the bytes in a temporary file and a filesystem-less guest cannot
import IGES at all. Three methods are host-local by nature: `classify` maps a transport
failure to Invalid vs Kernel on the host, `intrinsic_lineage` reports an empty lineage
(matching the empty `History` on op results), and `null_shape` is `None`.

`--geometry-backend=native` is the supported answer to both caveats today.

### JS modules (wasm)

`ferrocad_shell_js::JsScriptHost` implements `ScriptHost` over a page — the browser's
`window.__ferrocadJs` is an ES module the page loads (`?js=1` imports it before the wasm
module boots, because the command list is read once at startup). The crate calls out and
never links the document.

**The page is a trait, not a browser.** [`Page`] is the whole page contract; `WebPage`
implements it over `window` and is the only `cfg(wasm)` piece, so the crate builds
natively and its tests drive a fake page (the command merge, the display hook, the
document API, the events, the dialog round trip and the provider registry are all
covered without a browser). The desktop's page is `EnginePage` (behind `desktop`, B7):
an embedded QuickJS that loads `mods/<Name>/InitGui.js` the way the Python side loads
`InitGui.py`, aliases `window` to the global object and installs `ferrocad.call` over
the host's `DocumentApi`, so the module — `www/js-demo.js` itself — does not know which
host it is on. The browser's modules ship in `www/` and its page imports them; only the
loader differs. Since the packer writes each JS workbench beside the Python packs (B21),
the same `mods/AxisOverlayJs/InitGui.js` boots on both hosts.

**The document API and the presentation channels.** A JS workbench has to create objects
and set properties, and a second `ferrocad_core` in the page would be a second document.
So the host hands the JS half a `DocumentApi` (`ferrocad_doc_api`), which
`Page::install_kernel` turns into `window.ferrocad.call(request)` before the first command
runs. The same kernel installs `window.ferrocad.overlay(spec)` (a named program overlay
described as JSON), `.view(request)` and `.dialog(spec)`; the three are queued in the JS
host and ride on the next `CommandOutcome`, so the shell's overlay pull, view apply and
modal paths are reused. The page also answers the provider verbs (`providers`,
`setProvider`, `refreshProvider`, `providerSummary`, `providerSkin`), which is how a JS
mod appears in `Mods_Settings` and the header popover beside the native backends. The
page sees JSON, the host's one document answers, and Part arrives because the host
registered it — the document API itself is core-only. See
[`../../project/research/js-addons.md`](../../project/research/js-addons.md) for the
protocol, the three shapes (static link, document API, copied engine), the overlay
description and the JS provider registry.

The JS backend is the composition
`DocumentBackend::from_shared_registry().with_script_host(JsScriptHost::with_kernel(..))`.
The registry source is what the document API reads.

### wasm Python (RustPython)

`ferrocad_shell_pywasm::PywasmScriptHost` runs **RustPython**, a Python VM written in
Rust: no C ABI and no browser Python download. It includes
`python/ferrocad_shell/__init__.py` and its `catalog.json` **as source**, so the module
the interpreter runs is the one the native assembly imports.

The bindings are the one thing that does not carry over. Both Python backends reach the
engine through a native module registered in their interpreter — `ferrocad` (PyO3) under
CPython, `ferrocad` (a `rustpython-vm` module in `native.rs`) here — and only that module
touches `ferrocad_core`. The script and the App facade above it are byte-identical:

```text
CPython:    ferrocad_shell → imports `ferrocad` → ferrocad_py (PyO3 C-ABI)      → ferrocad_core
RustPython: ferrocad_shell → imports `ferrocad` → native.rs (rustpython-vm)     → ferrocad_core
            a script       → imports `Part`   → native_shapes.rs               → ferrocad_part → OCCT
```

**One `ScriptHost`, two runtimes.** The script half is
`ferrocad_python_host::PythonHost<R>`: the 35 `ScriptHost` methods, the JSON marshalling
and the error policies are written once, and an engine supplies `PythonRuntime` — the
call primitive (`CpythonRuntime` enters the GIL, `RustPythonRuntime` calls into its VM),
the boot/file hooks, and the typed hooks (display rows, tools, the `pivy` scene, the event
listener). What a facade *can* answer is a value (`Contract`): CPython is `FULL`, and so
are both RustPython hosts (it grew the groups one at a time; B18a). The desktop
`ThreadedRuntime` was `NONE` until its parameter store could be the app's file; with the
host-supplied file operations it is `FULL` too, and the document half answers what the
script cannot instead of the host calling a function that would raise, so a capability
that grows is one flag plus the facade code.
The seam is `crates/ferrocad_python_host`; the trail is
[`backend-parity.md`](../../project/record/tasks/backend-parity.md) B18.

**The facade is the desktop's own Python.** B18b installs, from source, the same
`python/FreeCAD` package, `python/FreeCADGui/__init__.py`, `python/FerroCADGui/__init__.py`
and `python/FerroCAD/` package the CPython half imports: documents, the parameter store
and units; the command registry, selection mirror, dialogs and observers; the provider
registry, settings and `ViewState`; and the semantic grid/axis/gizmo stores. A **native**
host imports that tree **from disk** (B18b item 3), so editing `python/` is visible to the
next desktop boot without a Rust rebuild; the tree is `FERROCAD_PYTHON_DIR`, else one
above the executable (the working directory is not searched, so launching from an
untrusted directory cannot inject packages). The browser, which has no
filesystem, installs
the embedded copy through a small loader. The native
module supplies what those expect from the engine: `Document`/`DocumentObject` over the
host's payload, `Quantity`/`Unit`/`Vector`/`Matrix`/`Rotation`/`Placement`/`TypeId`, and
the three property rules. `bootstrap.py` therefore keeps only the host gaps a
`host_env`-off (wasm) RustPython cannot fill — `io`, `contextlib`, `pathlib`, `traceback`,
`importlib`, `os`, `tempfile` — plus the wiring (`GuiUp`, the parameter file); with the
feature on, its `_missing` probes leave the real modules in place. It was
~2 050 lines of duplicate policy; it is ~250 lines of host shims, so a change to a
command, a provider rule or a store is one source for both runtimes.

The document answers over the **host's active document** and reads the payload fresh on
every access (`FreeCAD.ActiveDocument` is a live view, not a snapshot taken at import),
so the console follows an open or a close. The rows' `kind` and display text come from
`ferrocad_core::present`, so the property pane cannot drift between the two Python
backends.

The document is **written through the doorway**, not by a second binding. A host that
installs the process-wide registry (the browser's `live()` composition, and the desktop
preview's) answers `Document.addObject`, `Document.recompute` and a property assignment by
calling `ferrocad_doc_api` — the same `create`/`set`/`recompute` calls the JS and bundle
halves make — so a Python write is the write the model tree and the stage read next
(B18b item 5). A fixed-payload host (the crate's sample, a test) is a projection with
nothing behind it and keeps refusing writes. Creating, opening or closing a *document*
stays the document half's; deleting an object is not a doorway verb yet, and the facade's
`openTransaction`/`commitTransaction` are accepted no-ops, so each doorway write is its
own undo step.

**It answers the Gui app's presentation half.** The installed facade carries
`FerroCAD.Grid`/`Axis`/`Gizmo`, `FerroCADGui.ViewState`, the two view requests, and the
`FreeCADGui` command registry (`_COMMANDS`, `_command_list`, `_resources`, `_enabled`,
`_checked`, `_run`, dialog tokens). The runtime's `Contract` answers the whole API
now (`view`, `view_state`, `commands`, `selection`, `providers`, `settings`, `tree`,
`interaction`; B18a steps 1–7), so the shell's own Gui commands (`App_ToggleGrid`,
`App_ToggleAxisCross`, `App_ToggleGizmo`, `App_ViewWorkplane`, `View_GridSettings`,
`Dev_ToggleTools`) and every command a loaded workbench registers run *in Python* here
instead of falling back to the document half. `FreeCAD.GuiUp` is 1, so
`View_GridSettings` selects the tree card (B13b) rather than the headless modal.

It also mirrors the shell's **selection** (step 4: `FreeCADGui.Selection`, pushed down,
writes queued back, `Document.UndoCount`/`RedoCount` from the payload) and holds the
**mod provider registry and its settings cards** (steps 5 and 3:
`FerroCADGui.registerProvider`/`providers`/`activeProvider`/`providerSkin`/
`setActiveProvider`/`refreshProviders`/`settings`/`setSetting`/`resetAppearance`). The
selected backend and the values a script writes persist in the facade's
`FreeCAD.ParamGet`. The **provider selection** is additionally the shell's: the app
backend writes `Mods/Providers/<feature>` into the host settings store when
`Settings/<Feature>`'s row switches and re-applies it through the host's own switch at
boot, so a backend only the page lists (the JS axis cross) is restored beside the ones
the interpreter registers. **Where** it persists is the embedding host's choice
(`ParameterStore`): the browser and every embedded/test host keep it in memory, while the
desktop preview (`--script-host=pywasm`, `live_persistent`) points it at the app's file —
`FERROCAD_PARAM_FILE`, else `$XDG_CONFIG_HOME/ferrocad/parameters.json` — so the preview
reads and writes the same store the CPython half does. The host supplies the store's two
file operations (`native.rs`), because this interpreter has no ordinary POSIX layer; the
store, the typed groups and the file format stay `python/FreeCAD`'s. A predicate that raises disables its row (the
shared `_enabled` rule). The **model tree** appends the synthetic `Settings` root from that
same registry — the documents themselves stay the document half's, so nothing is listed
twice — and the **interaction hooks** resolve a mod's manipulator commits through
`FerroCAD.register_interaction_provider`/`register_manipulator_provider`. `add_datum_plane`
is the edition's, so a facade with no app script reports the hook absent and the document
half answers.

**Geometry is the kernel, bound not duplicated (B18b item 2).** `Part`, `Mesh` and
`MeshPart` are `ferrocad_shell_pywasm/src/native_shapes.rs`: `Part.Shape` wraps the same
`ferrocad_geom::Shape` the document half draws, every constructor, boolean, query and
tessellation calls `ferrocad_part::backend()` (OCCT, registered once per process), and
`MeshPart.meshFromShape` welds the kernel's per-face triangles into a
`ferrocad_mesh::Mesh`. `obj.Shape` reads the typed `ShapeProperty` from the registry and
`obj.Shape = …` writes it there, because a B-Rep is not editor text — the one write the
doorway cannot carry. This is the place the script half names the kernel; the doorway
stays kernel-free.

The **B-Rep explorer** is the same `surface_type`/`surface_data`/`curve_of` calls the
CPython binding makes, so both runtimes classify a face and an edge identically: a box
edge is a `Part::GeomLine`, a trimmed circular edge a `Part::GeomCircle`. `Part.Surface`
and `Part.Curve` are one class each rather than upstream's one per kind, and a member the
kind does not have raises `AttributeError`, so `hasattr(plane, "Radius")` answers what it
answers upstream. `Shape.Placement` is a value here, not the CPython binding's live view:
assigning one applies it when the shape is read, and `translate`/`rotate` keep returning
moved shapes, so a transformed shape reports identity.

**The stage is bound the same way (B18b item 2).** `ferrocad_shell_pywasm/src/native_stage.rs`
is the RustPython face of `ferrocad_stage_py`: `Tool` (a subclassable base driven through
`ferrocad_stage::Tool` by an adapter), `ShapeItem`/`Stage`, `PointerEvent`/`Hit` and the
enums, `Snap`/`SnapContext`/`Workplane`, `Camera`, `TransformGizmo`, and the published
view (`view_camera`, `set_view_preview_items`, `pick_at`). It also installs
`python/FreeCADGui/draft.py`, so `FreeCADGui.Snapper` and
`ferrocad_shell.tool_bridge('draft')` are the desktop's code on this host. A Python tool
is therefore the viewport's tool on both runtimes: `RustPythonRuntime::tool` wraps the
bridge in the native `Tool` interface, and on the desktop the worker keeps the live
object while `threaded::RemoteTool` forwards events and cancel over the channel. The
ranked picker both bindings use is `ferrocad_stage::view::ranked_pick`, so a pick cannot
mean one thing to `FreeCADGui.getObjectsInfo` and another to a CPython tool.

**Appearance is the document's view state, and a script can write it (B18b item 2).**
`obj.ViewObject` (`native.rs`) reads and writes `ferrocad_core::ViewState` on the object
in the registry — the same state `ferrocad_core::effective_color`/`drawable` give the
viewport — so `Visibility`, `ShapeColor`, `Transparency`, `DiffuseColor`,
`ShapeAppearance`/`ShapeMaterial` and `DisplayMode` set from a pywasm script are drawn on
the next sync. The state is created from `DefaultShapeColor`/`DefaultShapeTransparency`
on first access, and the `App::Origin` family stays opaque. `DocumentObject` forwards
those names when it has no property of that name (`box.Visibility = False`), and
`obj.Document` answers the document itself, which is what the facade's view-style store
keys on (`_view_style`: Draft's `LineColor`/`LineWidth`/`DrawStyle`). `Doc.Meta` and
`Doc.settings` are process state here, exactly as in the CPython binding — core never
persists them.

Because the facade is the real one, **real mods load**: `mods/GridOverlay`,
`mods/AxisOverlay` and `mods/GizmoOverlay` run here and declare their `grid`/`axis`/
`gizmo` providers, which `tests/mods.rs::the_shipped_settings_clients_load` pins. The
Coin/shader skins read a resource file and need the overlay bridge, so those still record
an error in the browser.

Three operational facts. `rustpython-vm` needs `host_env` **off** to build for
`wasm32-unknown-unknown`, so the dependency is declared twice: the base entry keeps the
browser feature set, and a target-scoped entry adds `host_env` for a native build (B18b
item 3). The browser feature set has no POSIX layer; the target-scoped entry adds
`host_env` for a native build. That used to force a `libc` pin in `Cargo.lock`;
RustPython 0.6 casts `libc::POSIX_SPAWN_SETSID` itself, so the pin is gone (0.6 also
needs rustc 1.97 — the workspace's `rust-version` — and holds the ruff AST at 0.16.5
in `ferrocad_shell_pywasm`'s manifest, which
[`backend-parity.md`](../../project/record/tasks/backend-parity.md) B18b item 3 explains).
Second, the compiler recurses, so a host raises the stack before
`PywasmScriptHost::new` (the tests use a 16 MiB worker thread; the browser sets the same
value as a link argument in `ferrocad_web_gpui/build.rs`, because `wasm-ld`'s default is
1 MiB). Third, no `window` dependency: RustPython is plain Rust, so this crate also
builds natively and its tests run in CI without a browser (as the JS half's host logic
now does — only its `WebPage` is `cfg(wasm)`).

**Qt Designer forms are one state machine with two bindings.**
`FreeCADGui.PySideUic.loadUi` imports `ferrocad_ui_py` lazily: on CPython that is the PyO3
extension, and on RustPython it is `ferrocad_shell_pywasm/src/native_ui.rs`, a
`#[pymodule]` over the same `ferrocad_ui` reader and the same `ferrocad_ui::state`
widget state machine (including `findChild`). Both expose `FormProxy`/`WidgetProxy`/
`SignalProxy`/`LayoutProxy`/`LayoutItemProxy` and `UiLoadError`, and a member outside the
modelled set raises the four-part `AttributeError` rather than a silent `None` — so a
workbench panel behaves the same whether the window runs CPython or the browser's
RustPython. `load_ui` takes a path, UTF-8 bytes or a `QFile`-like object, which is what
lets the browser's `:/ui/…` resources reach it through the pure-Python `PySide` reader.

**Coin scenes are one body with two adapters.** `from pivy import coin` is how 75 upstream
Python files build scene graphs, and `mods/GridOverlayCoin`, `mods/AxisOverlayCoin` and
`mods/GizmoOverlayShader` are the ones this repository ships. The rules are
`ferrocad_inventor`'s, not a facade's: `node::class_name` is the class table,
`fields` is the name→buffer table and Coin's `set("field VALUE")` parser, `view_root` is
the `ViewObject.RootNode` tree, and `overlays` is the pull registry a host drains. Each
runtime contributes only an adapter — `ferrocad_inventor_py` (PyO3) and
`ferrocad_shell_pywasm/src/native_coin.rs` (RustPython) — which is why the browser can
build, `addOverlay` and `RootNode` the same tree without a second implementation. The
RustPython adapter answers the subset the shipped workbenches use (the node classes those
tree builders touch, the field verbs `getNum`/`getValues`/`setValues`/`setValue`/
`set1Value`/`setNum`, `set`), so a class outside it raises `AttributeError` rather than
silently doing nothing; `SoType.fromName` and the camera/event classes are not bound there
yet.

**On the desktop the interpreter lives on a worker.** The VM is not `Send` and its
compiler recurses, so a host must raise the stack before the interpreter starts; a GPUI app
cannot raise its own (8 MiB on Linux and macOS, 1 MiB on Windows).
`threaded::ThreadedScriptHost` is the `ScriptHost` in front of a 16 MiB worker:
`ThreadedRuntime` sends every call over the channel, and the answers that need no
interpreter (the greeting, the grant) stay local. `--script-host=pywasm`
installs it over `live_persistent`, so the preview imports `python/` from disk, reads the
app's parameter file and answers the whole contract; the worker has a real POSIX layer
(`host_env`), while the facade's parameter store keeps using the host's two file
operations, which is what makes it independent of the interpreter's `open` (B7d).

**Installed by the browser, chosen by the page.** `ferrocad_shell_web` is the assembly:
it composes `DocumentBackend` with no script half, with `JsScriptHost`, or with
`PywasmScriptHost`, from the query string (`?runtime=plain|pywasm|js`, with `?js=1`
and `?pywasm=1` as the short forms). The wasm-Python configuration must use
`from_shared_registry()`: the facade reads `FreeCAD.ActiveDocument` from the same
registry the document half answers from, and that pairing is what makes the console and
the model tree one document, including after an open. The plain and JS
configurations build their sample directly, as they always have. A runtime that fails
to boot is logged and the host falls back to the document alone, so a host that
cannot start never costs the window.

### Which host ships which half

The seam has four scripting halves; each host serves three. `plain + pywasm` is the
intersection, and that is what makes the two-VM comparison a gate for both hosts at once:

| script half | native desktop | browser | why |
| --- | --- | --- | --- |
| none (`plain`) | ✓ `--script-host=plain` | ✓ | no engine; the Rust arms answer. A script-less app on either host |
| `PythonScriptHost` (CPython) | ✓ default (primary) | ✗ | PyO3 needs a native CPython C-ABI |
| `PywasmScriptHost` (RustPython) | ✓ `--script-host=pywasm` (feature `pywasm`) | ✓ default (primary) | the same host on the 16 MiB worker its compiler needs (`ThreadedScriptHost`) |
| `JsScriptHost` | ✓ default (subordinate; feature `js`) or `--script-host=js` alone | ✓ default (subordinate) | the contract is `Page`: `WebPage` and the desktop `EnginePage` implement it |

One table of names, two switches. `Runtime` lives in the seam
(`ferrocad_shell_api::runtime`), so `?runtime=` and `--script-host=` (or
`FERROCAD_SCRIPT_HOST`) accept the same spellings and refuse with the same sentence; the
*composition* stays with each host, because only the host knows what it linked. The
desktop's is `ferrocad_shell_python::compose`, and a name this build cannot serve is
reported and replaced by `plain` — the browser's rule, so a scripting host that cannot
start never costs the window. With no flag, the desktop installs **both** hosts
(`cpython,js`, CPython primary) and the browser installs **both** its hosts
(`pywasm,js`, RustPython primary); a `--addons` selection derives its own set, and
`--script-host=plain` / `?runtime=plain` is the document-only build.

One nuance the derivation made necessary (B14): **a member** a build cannot serve is
skipped, not fatal. `mods/` declares the hosts it wants (an `InitGui.js` asks for the JS
half); the base app's default features include `js`, so the default build installs it. A
build without that feature (or without `pywasm`) runs `compose_all("cpython,js")`, prints
the feature hint and carries on with the interpreter. Only a list with nothing
installable is replaced by `plain`, and then it is the member's own message (`--features
js`) that is reported, because that one is actionable.

**wasm addons are orthogonal to the runtime, on both hosts.** A bundle loads beside whatever
script half is running (the browser's page surfaces it; the desktop composes
`ferrocad_shell_wasm::Addons`), so `wasm` is a package format rather than a fifth name. A
bundle is sandboxed: its only import is the document API, it runs on an interpreter with no
executable memory, each call has a fuel budget — a workbench that loops forever traps
instead of freezing the window — and it is **read-only** unless its `<stem>.json` manifest
grants `"document": "read-write"`, refused into an ordinary `{"ok": false}` before the
request reaches the document. Both hosts enforce that: the desktop with
`document_api::is_write`, the page inside `loader.js`'s document API.

**On the desktop `--addons` is the mod *selection*, not a bundle list** (B16). Every mod the
payload or the checkout makes visible loads by default; naming any narrows the boot to
exactly those — a workbench package (`mods/GridOverlay`), a directory of packages (`mods/`)
or one bundle file. The one list (`ferrocad_shell_python::mod_roots`) feeds all four
consumers: the `--script-host` derivation, the Python loader, the wasm bundles and the
provider registry, so the flag cannot select a host without also selecting the mod that
asked for it. `--check-init` and `--render` parse it like the window does, so a diagnostic
reports the set that will actually boot. In the browser `?addons=` remains the bundle list:
the page ships no `mods/` tree and has no filesystem for the loader (D22).

The browser's answer to "no filesystem" is a fetched **pack** (B19): `tools/mods_pack.py`
turns each `mods/<Name>/` into `www/mods/<Name>.json` plus `index.json`, and the page
fetches one pack at a time after the first frame and hands it to
`AppBackend::load_workbench_pack`. The pack is the same two entry scripts the tree would
yield, loaded through the same Python helper, so the two delivery paths converge at the
loader; a batch is followed by `Shell::refresh_after_mods`, because the command list and
shortcuts are boot snapshots. The pack also carries the mod's `Resources/` (B21), because
activation reads a shader or a template from `os.path.dirname(__file__)`; the loader
installs those files before it runs the scripts, and the host with no filesystem serves
its `open` from them — which is what lets the Coin skins build their WGSL tree in the
browser.

![The packaging: one document half; four script halves against two hosts, with each host's
switch and what a build has to link; how each host is delivered — one native binary whose
features pick what is *linked* versus one wasm module that links everything; and the addon
format (one artifact, one import, no executable memory, a fuel budget, read-only until its
manifest grants writes)](../images/host-runtimes.svg)

Two engines were missing, and they are different dependencies:

- **a JS engine**, for the JS half — built on the desktop over `rquickjs` (QuickJS), behind
  the `desktop` feature of `ferrocad_shell_js` and the `js` feature of `ferrocad`;
- **a wasm engine**, for wasm addons — `ferrocad_addon_toy` already speaks a wasm import
  module (`ferrocad.call`) plus `(ptr, len)` exports, so **`wasmi`** hosts it by mapping
  that import onto `ferrocad_doc_api`'s document API, with the addon's JS glue
  (`loader.js`, `toy.js`) re-done in Rust. An interpreter rather than a JIT: smaller, fuel
  metering for third-party mod code, and no executable memory. **Not built.**

Neither is in a default build, so the release binary pays for neither. The decision trail,
what is left (desktop RustPython, the wasm addon engine) and the costs are **B7 / B7a–B7c**
in [`backend-parity.md`](../../project/record/tasks/backend-parity.md).

### What the window reports (About)

The composition is visible in the window, not only in the console. `Settings/About` is a
settings card — the same overlay and row list the grid card uses — whose rows the **shell**
synthesises (`ferrocad_shell_core::shell::panels::about`) from three facts: the
host-installed `Composition` (the app, the platform, the script halves this build could
actually install and the bundle file names), the boot's `load_workbenches` report now kept
on `ShellModel.workbenches`, and `provider_features()`. An inactive provider row is a real
switch (`ferrocad-provider:<feature>:<backend>`), so the card doubles as a runtime control.
It is opened from the app menu's synthetic `ferrocad-about` row: no backend answers a
`Settings/About` property question, and no `catalog.json` row is invented for chrome only a
window can show. Turning parts of the set *off* is B17a (built) in
[`backend-parity.md`](../../project/record/tasks/backend-parity.md): a `ferrocad-prefs:` row hides a
provider live (and refuses to activate it elsewhere) or records a mod refusal that the host
reads **before** the backend exists — `prefs.json` beside the user's parameters natively,
`localStorage` in the page — so the mod applies at the next start.

## 5. One display path

```text
Document ──(backend)──▶ Vec<StageMesh> ──(DisplaySync)──▶ Stage ──▶ draw
                          ▲
   ferrocad_core::{drawable, effective_color, origin}(document)  ← the shared rules
```

`ferrocad_shell_api::display` holds only `StageMesh`, the payload that crosses the seam.
The rules that decide *which* objects exist in the picture are document questions, so
they live in `ferrocad_core` and both hosts call the same functions:

- `drawable(document)` — an object a feature consumes is not drawn on its own; the
  feature's shape replaces it.
- `effective_color(object)` — the view colour, else the module default.
- `origin(object)` — the placement origin a `StageMesh` carries, which the triad hugs
  and a rotate pivot turns about.

The backend keeps `tessellate` (it owns the kernel) and assembles the `StageMesh`.

A script half with a **display hook** answers `stage_meshes` first (see §2): the
edition decides the `DisplayMode` (wireframe), a datum plane's translucent card, and
the toy edition's procedural meshes — none of which the document knows. The Rust
tessellation above is what a host with no hook gets: the browser, and a full-Rust
desktop.

## 6. Property presentation

`ferrocad_core::present` decides the editor kind, the display text and the text→value
coercion; `ferrocad_py` exposes exactly those to Python as `propertyKindOf`,
`formatProperty` and `coercePropertyText`. The rules the old duplicate tables got wrong:

- the kind comes from the **value**, never the property name, so a `Quantity` carries a
  unit and a module float cannot diverge from a Part length;
- one spelling of each value (`True`, `80.0`, `10 mm`, `#428cd9`, `Box: Edge1`);
- a colour edit keeps the alpha, and a multi-colour list refuses a single-colour edit
  instead of truncating it;
- a constraint clamps, an integer refuses `3.7`, and a bare float still takes `25 mm`.

## 7. The command catalogue is data

`ferrocad_shell_api::catalog` is the one table of built-in ids, labels, accelerators and
surfaces; `cargo run -p ferrocad_shell_api --example catalog` generates
`python/ferrocad_shell/catalog.json`, and `GetResources()` reads that JSON. Python still
owns behaviour and dynamic `addCommand`; the table owns only the built-ins, and a drift
test on each side fails when the two disagree.

## 8. Dependency rules

```text
ferrocad_shell_doc    -> ferrocad_core, ferrocad_stage, ferrocad_shell_api, serde_json
                         must NOT -> ferrocad_part, ferrocad_occt, gpui, pyo3
ferrocad_shell_rust   -> ferrocad_shell_doc, ferrocad_core, ferrocad_part,
                         ferrocad_occt, ferrocad_geom
                         must NOT -> gpui, pyo3, wasm-bindgen
ferrocad_shell_python   -> ferrocad_shell_core, ferrocad_shell_doc, ferrocad_py,
                         pyo3, gpui
                         may (feature `part`) -> ferrocad_shell_rust
                         may (native, feature `js`) -> ferrocad_shell_js,
                                 ferrocad_doc_api
ferrocad_web_gpui     -> ferrocad_shell_core, ferrocad_shell_web, wasm-bindgen
                         must NOT -> pyo3, ferrocad_py, ferrocad_inventor_py
ferrocad_shell_web    -> ferrocad_shell_rust, ferrocad_shell_pywasm,
                         ferrocad_shell_js (wasm), ferrocad_doc_api,
                         wasm-bindgen, js-sys (wasm)
                         must NOT -> gpui, pyo3, ferrocad_py, ferrocad_inventor_py
ferrocad_doc_api      -> ferrocad_core, ferrocad_protocol, serde_json
                         must NOT -> ferrocad_part, ferrocad_occt, gpui, pyo3
                         (Part arrives at run time through the object registry)
ferrocad_shell_api    -> ferrocad_stage, ferrocad_geom, ferrocad_types
                         must NOT -> ferrocad_occt, gpui, pyo3
ferrocad_shell_js     -> ferrocad_shell_api, ferrocad_inventor,
                         ferrocad_stage, wasm-bindgen (wasm),
                         rquickjs (feature `desktop`)
                         must NOT -> gpui, pyo3, ferrocad_py, ferrocad_shell_rust,
                                     ferrocad_core, ferrocad_part
ferrocad_shell_pywasm -> ferrocad_shell_api, ferrocad_core, ferrocad_inventor,
                         ferrocad_doc_api, ferrocad_geom, ferrocad_part,
                         ferrocad_mesh, ferrocad_stage, ferrocad_graphics,
                         ferrocad_occt, rustpython-vm,
                         rustpython-stdlib, rustpython-pylib
                         must NOT -> gpui, pyo3, ferrocad_py, ferrocad_shell_rust
```

The asymmetry between the two script halves is the shape of each backend.
`ferrocad_shell_js` must not name `ferrocad_core` at all: it calls out to the page and
reports what comes back, so the document stays `DocumentBackend`'s, and a core edge would
put a second document implementation one `use` away. `ferrocad_shell_pywasm` does name
`ferrocad_core`, because the rows it feeds the interpreter come from `present` and its
snapshot is a `Document`; it also names the kernel, because B18b item 2 binds `Part` and
`Mesh` for RustPython (the PyO3 `Part` cannot be loaded without a C ABI). `ferrocad_stage`
and `ferrocad_graphics` come along for the same reason: the browser's `ferrocad_stage` is
a binding over the crate and the published camera/hit types are the graphics crate's.
That makes the
script half a **second user** of the one `ferrocad_part`/`ferrocad_occt` pair, not a
second copy: the shape type and the registered backend are the document half's.

`ferrocad_shell_python` may name `ferrocad_shell_js` only on native and only behind the
`js` feature: the desktop's page is that same crate, and the reverse edge
(`shell_js` → `shell_python`) must never exist. `ferrocad_doc_api` comes along because
the page's document API needs the document, not because the host does.

`ferrocad_shell_pywasm` also cannot forbid `wasm-bindgen`: `rustpython-vm`'s `wasmbind`
feature is what gives `getrandom` a `wasm32-unknown-unknown` backend. The crate must
never *call* it, which is the rule that matters.

Both script halves are checked in CI with `cargo tree`; `ferrocad_shell_rust` has the
same guard for gpui/pyo3/wasm-bindgen.

## 9. Platform facts

**Dialogs.** GPUI ships `prompt_for_paths`/`prompt_for_new_path`, backed by
xdg-desktop-portal on Linux and `Unsupported` on the web. `PathPromptOptions` has no
extension filters, so the shell validates the suffix after the pick, and a missing portal
is reported as a status toast rather than an error.

**The web has no synchronous readback.** The wgpu presenter answers
`supports_pick() == true` on native and picks from an id buffer; on wasm it reports
`false`, so the viewport falls back to its CPU ray cast over the same queue and camera.
That is deliberate, not a regression: `map_async` cannot complete inside a frame.

**The wasm-Python runtime.** RustPython was chosen over Pyodide (a large download, a
JS-mediated binding layer and COOP/COEP) and MicroPython (least compatible with
`python/`). None of the three can load the `*_py` PyO3 modules, which settle the "reuse
the bindings" question: the layer that is shared is the script plus `ferrocad_core`.

## 10. Known costs and what is deferred

- **The CPython mesh hop, closed.** The host no longer round-trips the scene through
  JSON, and the producer no longer builds a Python object per number:
  `ferrocad_shell_python::python::stage_meshes` calls `stage_meshes_typed` and reads
  the rows through PyO3, and a provider may pack its arrays as `bytes` — the Part hook
  does, through `Shape.mesh(binary=True)` (`f32` triples for `positions`, `u32` for the
  index arrays). `stage_meshes()` and the docs tooling still get the JSON shape, because
  the text path unpacks the same buffers. A repeated sync does not re-mesh either: the
  `ShapeProperty` memoises its tessellation per shape handle, so an unchanged document
  costs a copy instead of a kernel pass. What remains is the *first* pass: `BRepMesh`
  spends ~100 µs per face whether or not the shape is already triangulated, so only
  meshing fewer faces (progress, not a coarser deflection) can shorten it. The cost is
  paid per edit — a drag preview repaints from the cached stage — not per frame.
  See [`opening-a-large-model.md`](../../project/tasks/opening-a-large-model.md).
- **CPU picking on wasm.** The fallback transforms every vertex of every packet into a
  fresh buffer, then scans every triangle, with no bounding-box pre-reject or BVH. Fine
  for the sample; the first thing to fix when a large model runs in the browser.
- **The `ferrocad_shell_python` split** (host and CPython backend in separate crates) waits
  for a second *product*, not a second edition of this one — the CPython-free host has to
  host something. An FCStd viewer is interpreter-free but not kernel-free (`.brp` is OCCT's
  payload, so scripted documents are the lossy case); a different kernel is a crate behind
  `ferrocad_geom::GeometryBackend`, with its own document format to match (B7).
- **A desktop JS engine and a desktop wasm engine both wait** (B7). The addon engine is
  settled — `wasmi`, an interpreter with fuel metering and no executable memory — and the
  JS page is built (`rquickjs`, behind `ferrocad_shell_js/desktop`), which brings its own
  cost: `rquickjs-sys` compiles vendored QuickJS as C, so only a host that turns the
  feature on pays it. Neither is in a default build today.
- **`ScriptHost::overlays()`** returning stage-native scenes is the documented
  replacement for `inventor_scene`; until then the Coin compatibility path stays.
- **A JS workbench can draw, but not make tools or observe.** The browser's `?addons=1`
  bundle gets the document API, so a command creates and edits objects, and the
  display hook (`stageMeshes`) puts an object the document cannot mesh on screen. The
  same workbench runs as a wasm module (`?addons=wasm`, `ferrocad_addon_toy`) whose only
  import is that document API. There is no JS `Tool`, no `apply_interaction` and no
  `mod-events` subscription yet, and a bundle cannot supply the grid/provider hooks. See
  [`js-addons.md`](../../project/research/js-addons.md) §7.
- **`ferrocad_shell_pywasm` has tools but no `pivy` path.** It is installed (the browser's
  `?pywasm=1` and the desktop's `--script-host=pywasm`), so the console, the property
  rows, document writes, the `Part`/`Mesh` kernel and the interactive stage are real:
  `ferrocad_stage.Tool` subclasses run in the viewport (the `python:` tool id), snap
  contexts and the Draft bridge work, and a script publishes preview items and reads the
  published camera. What it does not supply is the Coin scene: `inventor_scene` is empty
  and `pivy` is absent, so a mod that assembles an `SoSeparator` tree needs CPython.
  `mod-events` (the fixed low-frequency event set a mod subscribes to) is still an open
  task.
- **The browser pays for RustPython in binary size** even when it runs
  `?runtime=plain`: the interpreter is compiled in, not fetched. Nothing boots it
  unless the page asks, but the module is bigger. A cargo feature that drops the half
  from a lean build is the obvious follow-up if the size matters.
