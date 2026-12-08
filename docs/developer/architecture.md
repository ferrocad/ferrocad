# Architecture: layers, call paths, and the C-ABI question

Status: reference (2026-10-05). Companion to
[`python-bindings.md`](architecture/python-bindings.md),
[`placement-model.md`](architecture/placement-model.md),
[`milestones.md`](../project/record/milestones.md) and
[`releasing.md`](architecture/releasing.md).

This note answers three questions that the crate list alone does not make
obvious:

1. What calls what, at runtime?
2. Does `ferrocad_shell_python` call `ferrocad_core` directly, through PyO3, or both?
3. Is the `ctypes` backend (`ferrocad_ctypes`) needed, or is it dead weight?

## 0. The picture

![The four layers: the platform hosts (native desktop, browser wasm), the seam
(`ferrocad_shell_core` over `AppBackend` + optional `ScriptHost`), the pluggable
backends named by runtime (CPython, no-runtime Rust, JS modules, wasm Python, chosen in
the browser by `ferrocad_shell_web`), and the shared engine](images/host-backends.svg)

The picture has four bands: **hosts** own the process entry and the window, the
**seam** is shared, **backends** are named by the runtime they embed, and the
**engine** is one. In code: **the seam** is `ferrocad_shell_core` (window, chrome,
panels, viewport) over the `AppBackend`/`ScriptHost` traits in `ferrocad_shell_api`;
neither depends on the engine. **A host backend** implements them: `DocumentBackend`
(in `ferrocad_shell_doc`) is the kernel-free document half, and
`ferrocad_shell_rust`'s `PartEngine` supplies Part geometry when a build links it;
together they are the document half of every desktop and browser configuration.
`PythonScriptHost` (over `ferrocad_py`) is the CPython script half. **The engine** is
`ferrocad_core` + `ferrocad_part` over OCCT — the system library natively, the
prebuilt wasm kernel in the browser.

Only the browser is missing CPython; that is why the `DocumentBackend` composition
exists and why the seam is a trait rather than a Python module. The JS and
wasm-Python configurations are the same shape with a different runtime, and all
three browser configurations are `DocumentBackend` plus a `ScriptHost` — or plus
none — rather than a second document implementation. `ferrocad_shell_web` is the
browser's switch over them
(`?runtime=plain|pywasm|js`). The wasm-Python runtime is RustPython, and it does **not**
reuse the `*_py` PyO3 modules — those are CPython C-ABI extensions — so it reaches the
engine through its own native module; the layer that is shared is the
`python/ferrocad_shell` script and `ferrocad_core` (see
[`architecture/host-backends.md`](architecture/host-backends.md)).

### The kernel seam: one trait, two doorways

The picture above is the **host** axis. The geometry axis is separate: Layer 4
(`ferrocad_part`, `ferrocad_mesh`) names only `dyn GeometryBackend`, and that one
trait has two peers.

- **Layer 3A, native** (`ferrocad_occt`) runs `ferrocad_occt_cxx` and OCCT
  in-process, at full OS speed.
- **Layer 3B, wasm** (`ferrocad_occt_wasm_host`) is a pure-Rust Wasmtime proxy
  over the `alloc`/`dealloc`/`invoke` ABI. The guest `.wasm` is the *same*
  `ferrocad_occt` (3A) + `ferrocad_occt_cxx` (Layer 2) + OCCT (Layer 1) compiled
  for wasm32 and sandboxed.

One safe API, one backend implementation, two transports. A guest trap is a
recoverable error and the host respawns; on the wasm path an OCCT `SIGSEGV` is
impossible. See [`architecture/occt-integration.md`](architecture/occt-integration.md)
for the crate layout and
[`project/occt-backend-parity-status.md`](project/occt-backend-parity-status.md)
for the measured op coverage.

![The kernel seam: the GPU shell and four scripting runtimes over `ferrocad_doc_api`, `ferrocad_part` and `ferrocad_mesh`, then one `dyn GeometryBackend` branching to the native 3A -> 2 -> 1 stack and to the 3B Wasmtime proxy over a sandboxed guest carrying the same 3A + 2 + 1](images/occt-backend-seam.svg)

## 1. The components

| Component | Kind | Role |
| --- | --- | --- |
| `ferrocad_types` | `rlib` | Base value types (FreeCAD's `Base`): `Quantity`/`Unit`, `Vector3`/`Matrix4`/`Rotation`/`Placement`, and the kernel-neutral failure vocabulary (`InvalidReason`, `FailureKind`, `OperationFailure`, `Recovery`, `StandardFailureRecord`). A **leaf**. |
| `ferrocad_theme` | `rlib` | The visual-language token table (V0 of [`interaction/visual-language.md`](interaction/visual-language.md)): `draw` (linear RGBA at the renderer contract), `ui` (packed sRGB at the gpui boundary), the `navicube` palette, and the `linear ↔ sRGB` round-trip helpers. A **leaf**, so every GUI crate can share it without inverting the graph. |
| `ferrocad_graphics` | `rlib` | The **neutral graphics primitives**: the draw contract (`DrawPacket`/`RenderQueue`/`DrawBatch`/`Geometry`/`Vertex`/`Topology`, `MeshId`/`Generation`/`PickId`, `StateSnapshot`), the camera/viewport (`Camera`/`Projection`/`Viewport`/`Rect`) and CPU picking (`Ray`/`Hit`). Re-exports the `ferrocad_theme::draw` tokens from `theme`. A **leaf** above `ferrocad_types`/`ferrocad_theme`. |
| `ferrocad_geom` | `rlib` | The geometry seam: opaque `Shape`, `History`/`ElementRef`/`ElementMap` (re-exported from `ferrocad_lineage`), the failure vocabulary (re-exported from `ferrocad_types`), and the `GeometryBackend` trait (+ `NullBackend`). No kernel. A **leaf** above `ferrocad_types`/`ferrocad_curves`/`ferrocad_lineage`. |
| `ferrocad_sketch_solver` | `rlib` | The 2-D sketch constraint solver: Levenberg-Marquardt over analytic residuals, solved per connected island, plus a rank-revealing analysis reporting degrees of freedom, redundant constraints and conflicting ones; `SoftPrior` is the drag seam. Depends only on `ferrocad_curves`; no kernel, no C++, no Python. |
| `ferrocad_lineage` | `rlib` | The kernel-independent lineage vocabulary: `ElementRef`/`History`/`ElementMap`, `Lineage`/`ReverseMap`/`MapVersion`/`NamePolicy`, generic over the payload. No geometry, no document, no OCCT. |
| `ferrocad_occt` | `rlib` | Layer 3A, the native doorway: the full `GeometryBackend` over `ferrocad_occt_cxx` + OCCT, in-process. Needs OCCT to build; **not** a default member. |
| `ferrocad_occt_wasm_host` | `rlib` | Layer 3B, the wasm doorway: a pure-Rust Wasmtime proxy implementing `GeometryBackend` over the `alloc`/`dealloc`/`invoke` ABI. Links no C++ and no OCCT; respawns after a trap and rejects stale shapes. |
| `ferrocad_occt_wasm_abi` | `rlib` | The wire protocol shared by the guest and the host: the `op_registry!` source of truth, opcodes, request/response layout and status bytes. Kernel-free and Wasmtime-free. |
| `ferrocad_occt_wasm` | `cdylib` (wasm32) | The sandboxed guest: `ferrocad_occt` (3A) + `ferrocad_occt_cxx` (Layer 2) + OCCT (Layer 1) compiled for wasm32, exporting `alloc`/`dealloc`/`invoke`/`abi_version`. |
| `ferrocad_occt_artifacts` | `rlib` | Manifest parsing and fail-closed verification of the packaged kernel artifact (hash, size, ABI and OCCT pin). |
| `ferrocad_occt_conformance` | `rlib` | The shared `GeometryBackend` conformance suite, run by the native and wasm CI jobs. Test support only. |
| `ferrocad_core` | `rlib` | The pure-Rust engine: documents, properties, DAG, transactions, observers, expressions. No Python, no UI, no OCCT. Depends on `ferrocad_types` (and re-exports it). A **leaf** wrt the kernel. |
| `ferrocad_mesh` | `rlib` | The Mesh workbench core: the `Mesh` payload (points, facets, placement), STL, area/volume/component/planar/intersection/boundary operations, `Mesh::PropertyMeshKernel`, `Mesh::Feature` and `Mesh::FeaturePython`. No OCCT, no Python. |
| `ferrocad_py` | `cdylib` | The PyO3 extension, importable as the module `ferrocad`. The only bridge into `ferrocad_core`. |
| `ferrocad_mesh_py` | `cdylib` | The `Mesh` and `MeshPart` Python modules over `ferrocad_mesh`. `MeshPart` reaches `Part` through Python (`tessellate`, `makePolygon`), so this crate does not link the kernel. |
| `ferrocad_widgets` | `rlib` | Reusable `bite-gpui` widgets: window chrome, the text field/area, the domain-free `menu` (popover rows, status dots, hover, dividers), and the radial `wheel` (a custom-painted torus with pure wedge hit-testing, plus the `WheelMenu` sidecar that owns the armed/latched gesture and its overlay). Depends on `ferrocad_theme` and `bite-gpui`; on **neither** `ferrocad_core` nor `ferrocad_py`. |
| `ferrocad_ui` | `rlib` | The Qt Designer `.ui` reader (Q1): a typed form tree with source positions, no Qt, no Python and no rendering. **Not** the widget kit (that is `ferrocad_widgets`). |
| `ferrocad_ui_py` | `cdylib` | The PyO3 proxy layer over `ferrocad_ui`: `FreeCADGui.PySideUic.loadUi` and its form/widget/signal proxies. No Qt, no rendering. |
| `ferrocad_inventor` | `rlib` | The Coin/Inventor scene core: node AST, state accumulator, mesh compiler, events. Renderer-agnostic; re-exports `ferrocad_graphics`. |
| `ferrocad_stage` | `rlib` | The modern declarative CAD presentation: `ShapeItem`s on a `Stage`, interactive tools, the `TransformGizmo`, and the `Manipulator`/`InteractionCommit` seam a **workbench** implements to add its own draggable overlay. All compiled straight to `ferrocad_graphics` (no scene graph, no arena). Consumes `ferrocad_geom`'s tessellation vocabulary. Workbench-agnostic: it names no kernel, no document and no module. **Decoupled from `ferrocad_inventor`.** |
| `ferrocad_part_gui` | `rlib` | The Part workbench's **presentation**: the edge dress-up manipulator (`DressUpScrubber`) and the planar-face push/pull stem (`PushPullStem`), with their factories. Implements `ferrocad_stage::Manipulator`. **No kernel, no document, no `pyo3`, no OCCT.** Linked only by an edition that has Part. |
| `ferrocad_wgpu` | `rlib` | The wgpu backend: consumes `ferrocad_graphics` draw batches (pipelines, uniforms, MSAA, offscreen target, readback) and owns the deterministic snapshot path (`snapshot`). |
| `ferrocad_snapshot` | `bin` | The docs-screenshot bridge over `ferrocad_wgpu::snapshot`: `ferrocad_snapshot <spec.json> <out.png>`, `--validate`, stdin/stdout, atomic writes and the no-adapter exit code. Not published; see [`workbenches/screenshot-tool.md`](workbenches/screenshot-tool.md). |
| `ferrocad_inventor_py` | `cdylib` | The `pivy.coin` facade (scaffolding) over `ferrocad_inventor`. |
| `ferrocad_stage_py` | `cdylib` | The `ferrocad.stage` facade over `ferrocad_stage` (the modern stack's Python surface). |
| `ferrocad_viewport` | `rlib` | The `bite-gpui` viewport over an invented scene: `InventorViewport` (image path, pointer→pick→listener, clicks → `SelectionEvent`/`SelectionRef`, and the workbench `Manipulator` registry) plus a hosted `ferrocad_stage` (declarative items and interactive tools), the navigation cube (`NaviCube`), and the sample scene. Depends on `ferrocad_graphics`/`ferrocad_geom`/`ferrocad_inventor`/`ferrocad_stage` and the shared `ferrocad_theme` tokens. |
| `ferrocad_shell_api` | `rlib` | The **contract**: `AppBackend` (the document half) and the optional `ScriptHost` (the scripting half), plus every view model they return (bootstrap, tree rows, property rows, stage meshes, commands, dialogs, view requests, selection items). Depends only on pure crates — no gpui, no CPython, no GPU. |
| `ferrocad_shell_core` | `rlib` | The GPUI shell: `Shell`, the chrome, the panels, the viewport element, `DisplaySync`, the edition `Contributions` registry, and the file verbs with their host `FilePicker`. Platform-neutral, engine-neutral: it talks to an installed `AppBackend`. |
| `ferrocad_shell_python` | `rlib` | The **native** assembly: boots CPython (`pyo3` embed), implements `AppBackend` over the `FreeCAD`/`FreeCADGui` facades, and exports `run`/`run_with`/`run_edition_with` and `HostConfig`. |
| `ferrocad_shell_doc` | `rlib` | The **kernel-free document half**: `DocumentBackend`, a real `ferrocad_core::Document` behind `AppBackend` — the graph, the property rows, undo, `.FCStd` I/O, the model tree, the viewport stage and the command catalogue. The four things that need a kernel (registering a type, the sample, tessellation, a Part feature edit) are the `DocumentEngine` trait; with the default `NoEngine` the backend boots an empty sample and draws no stored shape. Platform-neutral and kernel-free: no Part, no OCCT, no gpui, no CPython. |
| `ferrocad_shell_rust` | `rlib` | The **Part backing** for the document half: `PartEngine`, the `DocumentEngine` that registers Part, decodes the embedded sample, tessellates through OCCT and builds the fillet/chamfer/push-pull features a manipulator commits. Small by design — everything the document must do without geometry lives in `ferrocad_shell_doc`. The browser host and a Part edition install it; the base app and the toy edition do not. |
| `ferrocad_web_gpui` | `cdylib` (wasm32) | The **browser** host: `ferrocad_shell_core` on GPUI's WebGL2 backend, the engine through `ferrocad_shell_web`, and the page bridge (file picker, download, `ferrocad_open`) — **no CPython anywhere in the graph**. |
| `ferrocad_shell_web` | `rlib` (wasm) | The browser's **runtime switch**: it composes `PartEngine::backend()` with no script half, with `JsScriptHost`, or with `PywasmScriptHost`, from the page's query string (`?runtime=plain\|pywasm\|js`; `?js=1` / `?pywasm=1` are the short forms). A failed runtime is logged and the host falls back to the document alone. |
| `ferrocad_doc_api` | `rlib` | The **document API** a non-Rust script runtime shares: `DocumentApi` over the process-wide registry, with JSON `document`/`properties`/`create`/`set`/`recompute` calls and the one payload presenter. Core-only — Part arrives through the registry the host populated — so a JS addon edits the host's one document instead of growing a second copy. |
| `ferrocad_addon` | `rlib` | The **bundle ABI** both wasm addons share: the `(ptr, len)` / packed-`u64` memory contract, the allocator the loader writes into, and the `ferrocad.call` import. A bundle's `abi.rs` is then only its exported entry points, so the `unsafe` half exists once. |
| `ferrocad_addon_toy` | `cdylib` + `rlib` | A **wasm workbench bundle**: the toy as a plain `wasm32` module that imports the document API (`ferrocad.call`) and holds no document. `toy.rs` is the workbench (pure, native tests against `DocApi`); `abi.rs` is the packed-string ABI. `www/addons/loader.js` instantiates it and the page serves it at `?addons=wasm`. |
| `ferrocad_addon_spring` | `cdylib` + `rlib` | A **wasm workbench bundle that computes geometry**: `mods/Spring/` stores three parameters on an `App::FeaturePython` that has no `Shape`, and the bundle draws the helix from them (`stage_meshes`, `display: "wireframe"`). No kernel, no `ferrocad_core` link — it is the sandbox doing what a sandbox is for. |
| `ferrocad_shell_js` | `rlib` (wasm32) | The **JS scripting surface**: `JsScriptHost` implements `ScriptHost` over the page's `window.__ferrocadJs` (an ES module: commands, `evaluate`, `runCommand`, `onEvent`). The JS backend is `DocumentBackend::with_script_host(JsScriptHost)`, not a second document implementation. `with_kernel` hands the page the document API (`window.ferrocad.call`), so a JS workbench edits the host's one document without linking `ferrocad_core`. The generated language facade (`src/facade.js`, written from `contracts/script-api/*.json` by `tools/script_api.py`) is evaluated onto the same `ferrocad` object at boot, so a workbench writes `ferrocad.Part.makeBox(…)` and `ferrocad.doc.create(…)` instead of request objects. Spike scope: the command list is static. |
| `ferrocad_shell_pywasm` | `rlib` | The **wasm-Python scripting surface**: `PywasmScriptHost` runs RustPython over the *same* `python/ferrocad_shell/__init__.py` and `catalog.json` (included as source), composed by `DocumentBackend::with_script_host`. Its `native.rs` binds `ferrocad_core` for RustPython (documents, quantity/unit, geometry values, the property rules); the App and Gui facades above it are the desktop's own Python, installed from source (`python/FreeCAD`, `python/FreeCADGui`, `python/FerroCADGui`, `python/FerroCAD`). `bootstrap.py` supplies only the host gaps (`io`, `contextlib`, `pathlib`, `traceback`, `importlib`, `os`, `tempfile`) and the wiring. The crate itself also builds natively so its tests run without a browser. Installed by the browser as `?pywasm=1`; not published. |
| `ferrocad` | `bin` | The base app (the general edition). Owns the app's Python entry module and, when packaged, its mods and interpreter; exposes `run`/`run_as`/`run_edition`/`run_edition_with`, which call `ferrocad_shell_python::run_with`. |
| `ferrocad_toy` | `bin` + `rlib` | A **kernel-free edition** and testbed: it creates a typed object (`Height`/`Width`/`Depth`/`Placement`/`DisplayMode`/`Color`), represents it through the display hook, and manipulates it with a `HeightGrip` **and** the generic `TransformGizmo`. It links no geometry module; it exists to prove the whole workbench surface is generic and to run that loop in the fast CI job. See [`toy-workbench.md`](workbenches/toy-workbench.md). |
| `python/FreeCAD` | package | The public, pure-Python `import FreeCAD` facade. |
| `ferrocad_gen` | `cdylib` | Generated PyO3 skeletons (M3c). A build-time experiment, not wired into the facade. |
| `ferrocad_ctypes` | `cdylib` | The legacy M0 C-ABI backend, **removed** (kept in §4 as the rationale). |

### 1.1 Module layout

The two presentation crates group their internals by responsibility. Every
submodule stays public, each folder's `mod.rs` re-exports the high-level items, and
the older flat module paths remain as aliases of the same modules — so both a
coarse (`ferrocad_stage::Stage`) and a fine-grained
(`ferrocad_stage::transform::gizmo::TransformGizmo`) import work.

```text
ferrocad_stage/src/
  scene/       Stage, ShapeItem, DrawMode
  render/      grid, axis, feedback, screen
  interaction/ input, tool, snap, manipulator, plane_points, declarative
  transform/   gizmo, session, protractor, measure_tape
  workplane/   workplane, stem

ferrocad_shell_api/src/          the shell/engine contract (no gpui, no CPython)
  app.rs       AppBackend
  types.rs     Bootstrap, PropRow, DocumentNode, …
  commands.rs  CommandInfo, CommandOutcome, Surface
  dialog.rs    DialogSpec, DialogField, Kind, ValueState
  view.rs      ViewState, ViewRequest, ProjectionName
  selection.rs SelectionItem
  display.rs   StageMesh

ferrocad_shell_core/src/         the platform-neutral GPUI shell
  app.rs       AppBackendSlot, install_backend, with_backend, the cx helpers
  model/       display (DisplaySync), selection (push), view (re-export)
  runtime/     interop (the zero-copy presenter)
  stage_view.rs  the published camera/stage/previews the facade pulls
  ui/          chrome, dialog (re-export), forms, shortcuts, dev_tools
  workbench/   commands (the four bridge fns), contributions, manipulators
  shell/       Shell + render.rs
    bridge/    context, dispatch, picking, viewport
    hud/       move_hud, pill
    panels/    properties, palette, popovers, dialogs, forms, loadout, devtools

ferrocad_shell_python/src/         the native assembly (core + CPython)
  lib.rs       run/run_with/HostConfig
  python.rs    the interpreter and the JSON boundary
  backend.rs   install/engine: the composition, and the Python-backed tools
  events.rs    the SoEventCallback listener
  headless.rs  offscreen render / STL export

ferrocad_shell_doc/src/          the kernel-free document half (no gpui, no CPython)
  backend.rs   DocumentBackend: AppBackend over ferrocad_core
  lib.rs       DocumentEngine (the four kernel points) and NoEngine

ferrocad_shell_rust/src/         the Part engine over ferrocad_shell_doc
  lib.rs       PartEngine: registration, the sample, tessellation, the feature edits
  examples/    headless.rs (boot it with no window and print the document)

ferrocad_web_gpui/src/           the browser host
  lib.rs       the wasm-bindgen entry point
  host.rs      the page's file picker / download and the re-entry handle

ferrocad_shell_js/src/           the JS script half
  lib.rs       JsScriptHost: commands, evaluate, runCommand, onEvent

ferrocad_shell_pywasm/src/       the wasm-Python script half
  lib.rs       PywasmScriptHost: the RustPython interpreter and the seam
  snapshot.rs  the document's property rows, from ferrocad_core::present

ferrocad_shell_web/src/          the browser's runtime switch
  lib.rs       Runtime: plain | pywasm | js, from the page's query string

ferrocad_doc_api/src/            the document API a script runtime shares
  lib.rs       DocApi: document/properties/create/set/recompute over the registry
  payload.rs   the one document payload (rows from ferrocad_core::present)
  bootstrap.py the host gaps and the wiring
  native.rs    the `ferrocad` module RustPython imports: documents and value types
```

The open-document registry lives in `ferrocad_core::Application` (the analog of FreeCAD's
`App::Application` / `App::GetApplication()`): the open documents (`Arc<Mutex<Document>>`),
the active document, document-lifecycle observers, and FreeCAD-style unique naming. The
PyO3 module delegates to it; the Python facade keeps no state (the binding retains only a
wrapper-identity cache).

## 2. Who owns the process: there are two entry points

The stack starts in exactly one of two ways.

**A. Rust owns the process** (the app shell):

```
ferrocad_shell_python
   |  embeds CPython (pyo3 "auto-initialize")
   v
CPython interpreter
   |  import ferrocad_shell ; import FreeCAD
   v
FreeCAD facade (python/FreeCAD)          <- pure Python
   |  import ferrocad  (a built-in module when the app links it)
   v
ferrocad_py  (module `ferrocad`)         <- PyO3
   |
   v
ferrocad_core                            <- pure Rust
```

**B. Python owns the process** (scripts, tests, upstream conformance):

```
python3 (hello_freecad.py, tests/, tools/conformance.py)
   |  import FreeCAD
   v
FreeCAD facade (python/FreeCAD)
   |
   v
ferrocad_py  (module `ferrocad`)
   |
   v
ferrocad_core
```

The facade and everything below it are identical in both. The only difference is
whether `ferrocad_shell_python` or `python3` started the interpreter.

## 3. "Does the host call core, PyO3, and CPython?"

The host's `[dependencies]` are `ferrocad_widgets`, `bite-gpui`, `pyo3`, `serde`,
`serde_json`. It names **neither `ferrocad_core` nor `ferrocad_py`**. So of the
three candidate paths:

| Path | Built? | Notes |
| --- | --- | --- |
| `host -> ferrocad_core` (direct Rust call) | **no** | A real, legitimate option. A GIL-free Rust path is exactly what a viewport render loop wants later. It is simply not needed yet, because the shell reads the model through the facade. |
| `host -> ferrocad_py -> ferrocad_core` (as a Rust library) | **no, and not possible** | `ferrocad_py` is a `cdylib` whose entire API is `#[pyclass]`/`#[pyfunction]`. It has no plain Rust entry point; it is reachable only through an interpreter. This is not a separate path. |
| `host -> CPython -> FreeCAD -> ferrocad_py -> ferrocad_core` | **yes** | This is the one path that runs, and it is path A of §2. |

So the sketch of "three paths" collapses to **one live path**, plus a
possible-but-unbuilt direct Rust path. "host -> pyo3 -> core" is not distinct
from "host -> CPython -> ... -> core": the `pyo3` crate is what does the
embedding, and the module it reaches is the same `ferrocad_py`.

## 4. The `ctypes` backend is not a second bridge. It is a second model.

This is the source of the confusion. A C-ABI backend would normally mean "the
same core, reached through a flat ABI":

```
CLAIMED:  FreeCAD -> ctypes -> ferrocad_ctypes -> ferrocad_core
```

But `ferrocad_ctypes` does **not** depend on `ferrocad_core`. It defines its own
`FcDocument`, `FcObject` and `Property`, its own global registry, and its own
naming rules. What actually exists is:

```
REALITY:  FreeCAD -> ctypes -> ferrocad_ctypes (its own, smaller model)
                               ^ never touches ferrocad_core
```

So `FreeCAD.backend` does not choose a *transport*. It chooses between two
independent implementations. That is why it is confusing: the fallback is not
slower PyO3, it is a different, narrower, and separately-maintained document
model that happens to share a name.

## 5. Is the C ABI needed? No.

The three reasons given in `python-bindings.md` §4 do not hold:

| Claimed reason | Reality |
| --- | --- |
| "Builds with no Python headers." | A build-environment constraint, not a deployment requirement. FreeCAD **is** a Python application: a CPython is always present, and building any extension needs its headers. CI installs `python3-dev`; the sandbox has them. |
| "CPython-implementation-agnostic escape hatch if `abi3` fails." | `abi3` already decouples the wheel from the CPython version. The C ABI only helps a **non-CPython** interpreter (PyPy, GraalPy), which FerroCAD does not target. |
| "Proves the core is not PyO3-shaped." | False as built: `ferrocad_ctypes` does not call `ferrocad_core` at all, so it proves nothing about the core. |

The capability check settles it: PyO3 can express everything the C ABI can
(functions, opaque handles, strings), plus real classes, signatures and
exceptions that the C ABI has to rebuild by hand. There is **no operation
reachable only through the C ABI**. Therefore the C ABI is not "absolutely
needed", and the correct move is a hard dependency on the CPython headers, with
the fallback deleted. **That removal has been applied** (2026-10-05):

* [x] deleted `crates/ferrocad_ctypes/`, its `members` entry and `Cargo.lock` record;
* [x] deleted `python/FreeCAD/_ctypes_backend.py` and `python/FreeCAD/_ffi.py`;
* [x] simplified `python/FreeCAD/__init__.py` to import `ferrocad` unconditionally
  (`backend = "ferrocad"` is still reported, which the shell surfaces);
* [x] dropped the ctypes copy from `build.sh` and the ctypes step from
  `.github/workflows/ci.yml`;
* [x] updated `README.md`, `python-bindings.md`, `mvp-path.md`, `rewrite-strategy.md`,
  `milestones.md`, and the book's Chapter 14 and Chapter 16.

The one genuine future use of a C ABI would be a **non-Python host** (a C++ or
game-engine embedder). If that ever happens, the ABI must be built *over*
`ferrocad_core` (so there is still one model). The deleted crate would not have
served that purpose even if it had been kept.

## 6. Dependency rules

These edges are the ones to keep. `ferrocad_core` stays geometry-free; the
value, analytic-curve and presentation-contract crates are leaves. Nothing ferrocad
depends on a `cdylib`.

```
ferrocad_types     -> (crates.io only)               [leaf: Quantity, Placement, ...]
ferrocad_theme     -> (no workspace deps)             [tokens: draw linear, ui sRGB, navicube]
ferrocad_curves    -> ferrocad_types                 [analytic half of Part: curves, wires;
                                                     no Shape, no OCCT, no document]
ferrocad_sketch_solver -> ferrocad_curves             [2-D sketch solver: LM + rank analysis;
                                                     no kernel, no C++]
ferrocad_graphics  -> ferrocad_types, ferrocad_theme [neutral draw contract + camera + pick; leaf]
ferrocad_geom      -> ferrocad_types, ferrocad_curves,
                      ferrocad_lineage
                                                     [seam: Shape, History, GeometryBackend;
                                                     `make_edge`/`curve_of` cross into curves]
ferrocad_mesh      -> ferrocad_core, ferrocad_types,
                      ferrocad_doc_api                [mesh payload, STL, operations,
                                                     Mesh::Feature(Python), and the
                                                     `"mesh"` script namespace; no OCCT,
                                                     no Part, no Python]
ferrocad_lineage   -> (no workspace deps)             [name, history, map, policy]
ferrocad_ui        -> roxmltree                        [.ui reader; no Qt, no gpui]
ferrocad_ui_py     -> ferrocad_ui, pyo3                 [PySideUic proxies; no Qt]
ferrocad_occt      -> ferrocad_geom, ferrocad_curves,
                      ferrocad_types, ferrocad_occt_cxx [kernel backend; never -> core]
ferrocad_core      -> ferrocad_types                 [re-exports; no OCCT]
ferrocad_py        -> ferrocad_core                  [rlib + cdylib]
ferrocad_widgets   -> ferrocad_theme, bite-gpui       [must not depend on core or py]
ferrocad_inventor  -> ferrocad_graphics, ferrocad_types
                                                     [scene core; re-exports graphics]
ferrocad_stage     -> ferrocad_graphics, ferrocad_types, ferrocad_geom
                                                     [modern presentation + Manipulator seam]
ferrocad_part_gui  -> ferrocad_stage, ferrocad_graphics,
                      ferrocad_geom, ferrocad_types    [Part's manipulator; no kernel/py]
ferrocad_wgpu      -> ferrocad_graphics, ferrocad_types, wgpu, bytemuck
                      (+ ferrocad_inventor for the InventorView seam)
ferrocad_inventor_py -> ferrocad_inventor            [pivy.coin facade; + pyo3]
ferrocad_stage_py  -> ferrocad_stage, ferrocad_graphics,
                      ferrocad_types, pyo3            [ferrocad.stage facade]
ferrocad_viewport  -> ferrocad_graphics, ferrocad_geom,
                      ferrocad_inventor, ferrocad_stage,
                      ferrocad_types, bite-gpui            [the gpui viewport; no wgpu, no pyo3]
                                                     [geom is a leaf: SelectionRef]
ferrocad_shell_api -> ferrocad_stage, ferrocad_inventor,
                      ferrocad_geom, ferrocad_types    [the AppBackend contract; pure]
ferrocad_shell_core -> ferrocad_shell_api, ferrocad_widgets,
                      ferrocad_viewport, ferrocad_stage,
                      ferrocad_inventor, bite-gpui     [the shell; no CPython]
ferrocad_shell_python -> ferrocad_shell_core, ferrocad_viewport,
                      ferrocad_wgpu, ferrocad_inventor_py,
                      ferrocad_stage_py, ferrocad_shell_doc, pyo3 (embed)
                                                     [native assembly: CPython backend]
                      must NOT -> ferrocad_py        [the *app* links it, not the shell]
                      may    -> ferrocad_shell_rust  [only with the `part` feature: the edition links Part]
                      must NOT -> ferrocad_part_gui  [a workbench's manipulator is the edition's]
ferrocad_shell_doc -> ferrocad_core, ferrocad_stage, ferrocad_shell_api,
                      ferrocad_theme, serde_json  [the document half; kernel-free]
                      must NOT -> ferrocad_part, ferrocad_occt, gpui, pyo3
ferrocad_shell_rust -> ferrocad_shell_doc, ferrocad_core, ferrocad_part,
                      ferrocad_occt, ferrocad_geom   [the Part engine; same in both hosts]
                      must NOT -> gpui, pyo3, wasm-bindgen [it is not a host]
ferrocad_web_gpui  -> ferrocad_shell_core, ferrocad_shell_web, wasm-bindgen
                      [browser host; no CPython]
                      must NOT -> pyo3, ferrocad_py, ferrocad_inventor_py
ferrocad_shell_web -> ferrocad_shell_rust, ferrocad_shell_pywasm,
                      ferrocad_shell_js (wasm), ferrocad_doc_api,
                      wasm-bindgen, js-sys (wasm)
                      [the browser's runtime switch; may name both halves]
                      must NOT -> pyo3, ferrocad_py, ferrocad_inventor_py
ferrocad_doc_api   -> ferrocad_core, ferrocad_protocol, serde_json
                      [the JSON API; core-only]
                      must NOT -> ferrocad_part, ferrocad_occt, gpui, pyo3
ferrocad_shell_js  -> ferrocad_shell_api, ferrocad_inventor,
                      ferrocad_stage, wasm-bindgen       [the JS script half]
                      must NOT -> gpui, pyo3, ferrocad_shell_rust,
                                  ferrocad_core, ferrocad_part
ferrocad_shell_pywasm -> ferrocad_shell_api, ferrocad_core,
                      ferrocad_inventor, ferrocad_doc_api,
                      rustpython-vm/-stdlib/-pylib
                                                         [the wasm-Python script half]
                      must NOT -> gpui, pyo3, ferrocad_py, ferrocad_shell_rust,
                                  ferrocad_part, ferrocad_occt
ferrocad           -> ferrocad_shell_python, ferrocad_py     [base app: links the module in, embeds payload]
                                                     [run_edition: an edition's app script]
                                                     [features: `part` turns the OCCT document half on]
ferrocad_parametric -> ferrocad (features = ["part"]), ferrocad_part_py,
                       ferrocad_mesh_py,
                       ferrocad_part_gui             [the edition registers Part and Mesh]
ferrocad_toy       -> ferrocad, ferrocad_shell_python, ferrocad_stage,
                      ferrocad_geom, ferrocad_graphics,
                      ferrocad_types                 [kernel-free edition + testbed]
python/FreeCAD     -> ferrocad (built-in module when linked, else a .so on sys.path)
```

`ferrocad_geom` owns the one curve/kernel crossing: `make_edge(&EdgeCurve)` and
`curve_of(&Shape)` (implemented in `ferrocad_occt` with `BRepBuilderAPI_MakeEdge`
and `BRep_Tool::Curve`), and `ferrocad_part` re-exports `ferrocad_curves` so a
Part consumer gets both halves from one crate. The forbidden edges (no
`curves -> geom`, no `core -> curves`, no workbench `-> occt`) are listed in
[`architecture/part-draft-layering.md`](architecture/part-draft-layering.md) §5.3.

`ferrocad_core` stays geometry-agnostic and does **not** depend on `ferrocad_geom`: the
`GeometryBackend` trait lives in `ferrocad_geom`, the kernel behind it in `ferrocad_occt`,
and `ferrocad_part` consumes the seam (it owns `Part::Feature`, the `Part::Fillet` /
`Part::Chamfer` features and the shape/extension property). Core's document-object SPI is
the `object_registry` behaviour seam plus the extensible `Property::Extension` value, so a
module's types construct and execute without core knowing the kernel. `ferrocad_occt` is
not linked by any default build. See [`occt-integration.md`](architecture/occt-integration.md).

The rule that keeps the design honest: **the shell talks to the model through the
`FreeCAD` API, exactly like a workbench does.** A direct `shell -> ferrocad_core`
edge is a permitted future optimisation for the render loop, but it must be
added deliberately, not by accident, and it must never bypass the same
`ferrocad_core` that Python uses. A second rule follows from the editions: **the
shell names no workbench** — a module reaches the window by registering the hooks
in §9, and a workbench's Rust-side manipulator reaches it through the
[`Contributions`](../../crates/ferrocad_shell_core/src/workbench/contributions.rs) registry (§10).

## 7. Editions and repackaging

The shell library is the base of a family of product editions (FerroCAD: Architecture,
Furniture, and so on). The plan is a shell **library** plus thin per-edition
binaries, not forks; that is why the crate is `ferrocad_shell_python` and not named for a
platform. See [`repackaging.md`](architecture/repackaging.md).

## 8. Where the Python lives

The shell library (`ferrocad_shell_python`) owns the **interpreter**: it boots CPython,
puts directories on `sys.path`, and marshals JSON. It ships **no** application
scripts, so it can serve any app or edition.

The application (`ferrocad`, or an edition) owns the **scripts**: the entry module
it names in `HostConfig.entry_module`, and the directories in
`HostConfig.python_paths`. In the repository these are `python/ferrocad_shell` and
the `FreeCAD` facade (development); in a packaged build they are the app's startup
scripts and its `Mod/` workbenches, shipped inside the distribution beside the
bundled interpreter.

An edition is the same shape: it registers its built-in module (e.g. `Part`) and
calls [`ferrocad::run_edition_with`](../../crates/ferrocad/src/lib.rs) with its own entry
module (`python/ferrocad_parametric`) and the Rust-side manipulators its workbench
contributes (`ferrocad_part_gui::fillet_manipulator`). That script re-exports the
base shell's data functions and registers the module's hooks (§9); `ferrocad_shell`
itself never names a workbench, so the base app and every edition share it unchanged.

This is FreeCAD's own split: the interpreter belongs to the application, while the
workbench (`Mod/`) scripts ship with the distribution.

The sources stay in one canonical tree (`python/` at the repository root).
Packaging copies them (maturin for the wheel, `xtask` for the app bundle) rather
than duplicating them into a crate; see [`distribution.md`](architecture/distribution.md) §8.

Workbench scripts (`mods/*/Init.py`, `InitGui.py`) are loaded at boot
**best-effort**: a script that raises is reported with its traceback and the app
continues. Nothing about a broken workbench is fatal.

## 9. Module hooks: how a workbench reaches the shell

The shell must serve any edition, so it names **no workbench**. A module contributes
to the window through two **hooks** on the `FerroCAD` module, registered when the
module is imported:

| Hook | Provider | Used by |
| --- | --- | --- |
| `FerroCAD.register_display_provider(f)` → `FerroCAD.display_mesh(obj)` | `f(obj) -> tessellation dict or None` (`positions` and the index arrays may be packed `bytes`) | the viewport stage (`ferrocad_shell.stage_meshes`) |
| `FerroCAD.register_interaction_provider(f)` → `FerroCAD.interaction(obj, manipulator, action, element, values)` | `f(obj, manipulator, action, element, values) -> {"ok": …} or None` | a manipulator commit (`ferrocad_shell.interaction`) |

A provider returns `None` for a request it does not own; the shell asks each in turn.
The interaction hook is **generic by design**: the manipulator id and action travel as
data, so a new workbench adds a provider without a new `FerroCAD` function.

```
ferrocad_shell (base app script)            ferrocad_parametric (edition script)
  stage_meshes()  ── FerroCAD.display_mesh  ──▶ hooks ──▶ Part display provider
  interaction()   ── FerroCAD.interaction   ──▶ hooks ──▶ Part interaction provider
       ▲                                                        │
       └──────────── HostConfig.entry_module ◀── run_edition_with ─┘
```

Why not `import Part` in the shell? The base app does not link Part and another
edition may not either; a shell that names one workbench cannot serve the family.
Why not a full `ViewProvider`? Upstream puts view providers on `FreeCADGui`; that
module is still a console-mode stub, so these two functions are the minimal seam
until M5. When `FreeCADGui` grows a real `ViewProvider`, both move there and the
providers become objects; the shell's call sites do not change.

The **manipulator itself** is not a Python hook: it is Rust drawing, so it reaches
the shell through `Contributions` (§10). The two halves meet at the commit: the
viewport reports neutral `InteractionCommit` data, the shell routes it to the app
script's `interaction` hook, and that provider decides what the edit means.

## 10. The interaction model: manipulators are data, not a shell feature

A **manipulator** is a workbench's draggable overlay (the Part edge fillet arc, a BIM
wall-thickness grip, a rebar hook). It is not generic presentation, so it does not
live in `ferrocad_stage`; and it is not shell behaviour, so it does not live in
`ferrocad_shell_python`. The shared thing is the **seam**, and each workbench brings its own
implementation:

```
ferrocad_stage        Manipulator · InteractionCommit · Stage · ShapeItem       (generic)
      ▲
ferrocad_part_gui     DressUpScrubber · dress_up_scrubber_for · fillet_manipulator
      ▲
ferrocad_parametric   base_contributions().with_manipulator(fillet_manipulator)
      ▲
ferrocad_shell_python         hosts whatever factories the edition registered; names none
```

Why not let `ferrocad_stage::Stage` own the dress-up mapping? Because BIM has no
dress-up. Putting a fillet arc in the generic layer means every edition links and
reasons about a Part concept, and a mesh-only or IFC-backed workbench inherits a
manipulator it can never satisfy. The stage owns only what **every** workbench
shares: shapes, tools, snapping and the transform gizmo.

Why not a typed commit enum? The commit crosses three crates that must not name any
workbench (`ferrocad_stage`, `ferrocad_viewport`, `ferrocad_shell_python`). A closed enum
would put every workbench's payload in all three. Instead the commit carries:

```rust
pub struct InteractionCommit {
    pub manipulator: &'static str,   // registry id, "dress_up"
    pub target: u32,                 // entity
    pub element: Option<String>,     // "Edge3"
    pub action: String,              // "fillet" / "chamfer"
    pub values: Vec<f64>,            // in the manipulator's documented order
    pub readout: String,             // "R 3.50 mm"
}
```

The manipulator that produced it can decode it back losslessly
(`DressUpChange::from_commit`), and the document layer never parses the numbers: the
app script hands `values` to the provider that owns the id.

What a workbench registers, and what the base app does not:

| Edition | Rust contribution | Python provider |
| --- | --- | --- |
| base (`ferrocad`) | none beyond `base_contributions()` | none (`display_mesh` yields nothing) |
| Parametric | `ferrocad_part_gui::fillet_manipulator`, on top of `base_contributions()` | `Part::Fillet` / `Part::Chamfer`, and the `transform` commit |
| Toy | `ferrocad_toy::height_grip` + `move_gizmo`, on top of `base_contributions()` | `Height`, `Placement`, the display properties |
| BIM (future) | its own factories, or none | its own `interaction` provider |

An edition starts from [`ferrocad::base_contributions()`](../../crates/ferrocad/src/lib.rs),
not from `Contributions::default()`: the base composition carries the shared move
gizmo (the generic triad at a whole object's base corner), and a workbench
manipulator is **added** to it. Starting from `default()` still compiles and still
hosts the workbench manipulator, which is exactly how the Part edition lost its
triad.

The gizmo is a contribution too: `Contributions::with_gizmo(factory)` returns a
`TransformGizmo` for a selection. The viewport reports a drag as
`ViewportEvent::Transform`, and `GizmoCommitEvent::to_interaction` turns it into the
same neutral commit (`"transform"` / `"apply"`, 16 matrix elements), so the workbench
receives it through the **same** `interaction` hook as any other manipulation. The
shell therefore has one route for every edit, whether it came from a workbench
manipulator, the generic gizmo, or (later) a toolbar.

The viewport picks manipulators **before** the gizmo and the scene, most recently
added first. The shell calls the registered factories on every selection and hosts
the first one that answers (`Option<Box<dyn Manipulator>>`); a selection nothing
claims clears the slot, and the click falls through to the scene as before.

## 11. Verification

The guarantees in this note are checked by the default test suite:

* `ferrocad_stage` — the `Manipulator` vocabulary and the stage's own items emit;
* `ferrocad_part_gui` — the arc geometry, the scrub, and the `InteractionCommit`
  round-trip (`DressUpChange::from_commit`);
* `ferrocad_viewport` — a **fake** manipulator (no Part linked) is hovered, dragged,
  committed, cancelled, and wins over the gizmo;
* `ferrocad_shell_python` — `Contributions` routing (manipulator **and** gizmo factories) and
  `DisplaySync`'s entity map, colour and draw-mode plumbing;
* `ferrocad_toy` — the whole workbench surface with **no kernel use**: it creates an
  object (and undoes/redoes it), represents it, resizes it with the grip, moves it
  with the gizmo (and undoes that), and round-trips it through save/open
  (`the_toy_workbench_creates_represents_manipulates_and_records`);
* `ferrocad_parametric` — the same loop with the real Part arc
  (`the_part_fillet_manipulator_drives_the_document`);
* `ferrocad_part_py` — the edition's `interaction` hook creates a `Part::Fillet`
  through the app script.

Together they hold the line that matters: `ferrocad_part_gui` is the only *presentation*
crate that names Part (besides the `ferrocad_part` module, its `ferrocad_part_py`
binding and the `ferrocad_parametric` edition that composes them), and nothing in the
viewport, stage or shell depends on it.
