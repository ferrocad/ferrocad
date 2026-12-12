# Document index

Status: index (2026-10-29). Every Markdown note under `docs/`, grouped by the folder
and audience it serves. The folders are split by **audience and stability** (see
[project/documentation.md](project/documentation.md)); this page is the complete map,
and [README.md](README.md) is the short tour.

| Folder | Audience | Stability | Published |
| --- | --- | --- | --- |
| [General concepts](#general-concepts) | general readers: the concepts behind 3D CAD and FerroCAD | stable | yes, in the mdBook |
| [User documentation](#user-documentation) | UI users, and the generated API workflows for console, macro and script users | stable | yes, in the mdBook |
| [Mods documentation](#mods-documentation) | addon authors: mods, workbenches, scripts | stable | yes, in the mdBook |
| [Python API reference](#python-api-reference) | API users: the exact signature reference | stable | yes, in the mdBook |
| [Developer documentation](#developer-documentation) | people changing FerroCAD | stable | no, repository only |
| [Project documentation](#project-documentation) | maintainers and contributors | unstable | no, repository only |

Each note appears **once**, under its primary folder. When a note serves a second
audience, its opening links across rather than duplicating the text. The first four
folders are what `tools/build_book.py` publishes at
<https://ferrocad.github.io/docs/>; `developer/` and `project/` stay in the repository.

## Where do I start?

| I want to… | Start here |
| --- | --- |
| understand 3D CAD concepts | [general/README.md](general/README.md) |
| use the app's window (UI) | the [UI quickstart](user/explanation/ui-quickstart.md), [user/README.md](user/README.md), [UI controls](user/explanation/ui-controls.md) and the [repository README](../README.md) |
| use the Python console, a macro, or a script (API) | [UI users and API users](user/explanation/ui-and-api.md), then [user/README.md](user/README.md) and [python-api/index.md](python-api/index.md) |
| write a mod or a workbench | [mods/README.md](mods/README.md) |
| drive `FreeCAD` from another program | [mods/README.md#the-json-boundary-for-automated-clients](mods/README.md#the-json-boundary-for-automated-clients) and [python-api/ferrocad_shell.md](python-api/ferrocad_shell.md) |
| change FerroCAD | [developer/README.md](developer/README.md) and [developer/architecture.md](developer/architecture.md) |
| understand why, or what is next | [project/direction/rewrite-strategy.md](project/direction/rewrite-strategy.md), [project/ROADMAP.md](project/ROADMAP.md) and [project/TODO-15-11-2026.md](project/TODO-15-11-2026.md) |
| find what a label means | [project/labels.md](project/labels.md) |

## General concepts

Explanations of the ideas behind 3D CAD and FerroCAD. They serve a general audience —
UI users, API users and developers — and avoid task steps and crate internals except
where the mapping needs them.

- [general/README.md](general/README.md) — the overview and reading order for the five chapters.
- [general/01-the-dna-of-3d-geometry.md](general/01-the-dna-of-3d-geometry.md) — analytic surfaces, NURBS, B-Rep and meshes.
- [general/02-the-great-translation.md](general/02-the-great-translation.md) — tessellation, Coin3D and the GPU pipeline.
- [general/03-topological-naming.md](general/03-topological-naming.md) — parametric history, splits and merges, and the naming problem.
- [general/04-how-freecad-organizes-geometry.md](general/04-how-freecad-organizes-geometry.md) — the `App`/`Part` split and why kernels cannot simply be swapped.
- [general/05-how-ferrocad-organizes-this.md](general/05-how-ferrocad-organizes-this.md) — how FerroCAD's crates map onto each layer.
- [general/06-where-a-shape-sits.md](general/06-where-a-shape-sits.md) — the gentle version of the placement model: body frame vs document frame, rigid placements, frames inside frames, and why a boolean needs both inputs in one frame.

## User documentation

The pages a user reads. The tutorial and most how-to pages are **generated** by
`tools/userdocs.py` from the executable workflows in `tools/workflows/`, so a code block
is the code that ran and a table is what it read back. The explanation pages and the
loadout how-to are authored. Never hand-edit the generated pages; edit the workflow. The
mdBook edition is assembled from these pages and the addon pages below.

- [user/README.md](user/README.md) — the generated index and progress list; the workflows implemented today.
- [user/tutorials/first-model.md](user/tutorials/first-model.md) — build your first model, one pass end to end.
- [user/how-to/documents-and-properties.md](user/how-to/documents-and-properties.md) — create a document and edit its properties.
- [user/how-to/grid-visibility.md](user/how-to/grid-visibility.md) — turn the reference grid on and off.
- [user/how-to/model-a-nurbs-surface.md](user/how-to/model-a-nurbs-surface.md) — build a clamped B-spline patch with `Part.BSplineSurface`.
- [user/how-to/parametric-recompute.md](user/how-to/parametric-recompute.md) — wire two objects together with an expression.
- [user/how-to/selection-and-commands.md](user/how-to/selection-and-commands.md) — drive a command from the selection.
- [user/how-to/solid-from-a-nurbs-surface.md](user/how-to/solid-from-a-nurbs-surface.md) — extrude a B-spline face or cap a closed surface to make a solid.
- [user/how-to/text-to-3d.md](user/how-to/text-to-3d.md) — turn a font into 3-D text with `Draft.make_shape_string`, then extrude, raise or etch it.
- [user/how-to/tool-loadout.md](user/how-to/tool-loadout.md) — switch Move / Push-Pull / Fillet, the `Select ▾` filter, and hover-to-arm.
- [user/how-to/toy-workbench.md](user/how-to/toy-workbench.md) — create, display and manipulate an object in the toy edition.
- [user/how-to/undo-and-persistence.md](user/how-to/undo-and-persistence.md) — undo an edit and reload the document.
- [user/explanation/how-the-shell-talks-to-the-document.md](user/explanation/how-the-shell-talks-to-the-document.md) — why the shell is a client of the facade, and why dialogs are data.
- [user/explanation/ui-and-api.md](user/explanation/ui-and-api.md) — a gentle introduction to UI users, API users (console, macros, scripts), and the FreeCAD/Ondsel history behind the split.
- [user/explanation/placement.md](user/explanation/placement.md) — what a body's placement is: its own frame vs the document frame, what Move and Rotate change, and where the placement shows up.
- [user/explanation/ui-quickstart.md](user/explanation/ui-quickstart.md) — the one-screen map of the controls, the wheel/action-bar split and the add-vs-modify sorting rule.
- [user/explanation/ui-controls.md](user/explanation/ui-controls.md) — the window's controls at a glance, and where each control surface lives.
- [user/explanation/ui-chrome.md](user/explanation/ui-chrome.md) — the title bar, application menu, status line and Dev Tools window.
- [user/explanation/ui-toolbars.md](user/explanation/ui-toolbars.md) — the floating viewport toolbar: Grid, Axes, WP, Gizmo, Select and Snap.
- [user/explanation/ui-action-bar.md](user/explanation/ui-action-bar.md) — the bottom-centre action bar, the active tool strip and the Search palette.
- [user/explanation/ui-wheel-menu.md](user/explanation/ui-wheel-menu.md) — the radial object-verb menu: armed/latched gestures and the context target.
- [user/explanation/ui-tool-loadout.md](user/explanation/ui-tool-loadout.md) — the bottom-left loadout, the slots and the `Select` topology filter.
- [user/explanation/ui-move.md](user/explanation/ui-move.md) — the Move hand: the coordinate row, offsets vs coordinates and hover-to-arm.
- [user/explanation/ui-rotate.md](user/explanation/ui-rotate.md) — the Rotate rings: the angle row, the one-ring lock and `Reset 0°`.
- [user/explanation/ui-extrude.md](user/explanation/ui-extrude.md) — the Push/Pull stem: extrude and pocket, and the browser gap.
- [user/explanation/ui-fillet.md](user/explanation/ui-fillet.md) — the Fillet edge scrubber, radius/chamfer and the browser gap.
- [user/explanation/sketcher.md](user/explanation/sketcher.md) — the constrained 2-D profile: the constraint model, the pure-Rust solver, drawing and padding, and the vertex grips.
- [user/explanation/sculpt.md](user/explanation/sculpt.md) — the Sculpt bundle: the cage/skin/body recipe, Catmull-Clark and sewn patches, the control-point grip and persistence.

## Mods documentation

The authored external contract for mods, workbenches and automated clients. The
background notes they lean on are in development: the command model in
[developer/workbenches/actions-and-tools.md](developer/workbenches/actions-and-tools.md),
the provider design in [developer/workbenches/mod-providers.md](developer/workbenches/mod-providers.md),
a complete workbench in [developer/workbenches/toy-workbench.md](developer/workbenches/toy-workbench.md),
and the naming boundary in
[developer/architecture/api-namespaces.md](developer/architecture/api-namespaces.md).

- [mods/README.md](mods/README.md) — the external contract: what a mod is, the five contributions, the JSON boundary and the reading order.
- [mods/minimal-mod.md](mods/minimal-mod.md) — a complete mod you can load today.
- [mods/mod-anatomy.md](mods/mod-anatomy.md) — the directory, the startup scripts, the lifecycle and the isolation rules.
- [mods/commands.md](mods/commands.md) — commands, resources, dialogs and the `view`/`tool` requests.
- [mods/display-and-interaction.md](mods/display-and-interaction.md) — display meshes, interaction edits and the manipulator commit path.
- [mods/providers.md](mods/providers.md) — one active backend per feature, and who owns the switch.
- [mods/settings-and-parameters.md](mods/settings-and-parameters.md) — `ParamGet`, the settings tree and `FerroCAD.Grid`.
- [mods/testing-a-mod.md](mods/testing-a-mod.md) — headless tests for a mod, with no GPU.

## Python API reference

The generated signature reference, read from the live modules by `tools/api_docs.py`.
Do not hand-edit these pages; the source is the module itself.

- [python-api/index.md](python-api/index.md) — the reference landing page, module by module.
- [python-api/FreeCAD.md](python-api/FreeCAD.md) — the `FreeCAD` module API.
- [python-api/FreeCAD.Base.md](python-api/FreeCAD.Base.md) — `FreeCAD.Base`: values, vectors, placements and exceptions.
- [python-api/FreeCAD.Units.md](python-api/FreeCAD.Units.md) — `FreeCAD.Units`: quantities, unit strings and conversion.
- [python-api/FreeCAD.Console.md](python-api/FreeCAD.Console.md) — `FreeCAD.Console`: the print/log API.
- [python-api/FreeCADGui.md](python-api/FreeCADGui.md) — `FreeCADGui`: commands, selection, providers and view state.
- [python-api/FerroCAD.md](python-api/FerroCAD.md) — the FerroCAD-only `FerroCAD` module.
- [python-api/FerroCADGui.md](python-api/FerroCADGui.md) — the FerroCAD-only `FerroCADGui` module.
- [python-api/ferrocad_shell.md](python-api/ferrocad_shell.md) — the JSON bridge the shell calls.

## Developer documentation

Stable design and reference notes for people changing FerroCAD. The folder landing page
is the place to start; the research notes that shaped these designs are under
[project/research/](project/research/README.md), and the code-adjacent decisions stay
here.

- [developer/README.md](developer/README.md) — the folder landing page and reading order.
- [developer/architecture.md](developer/architecture.md) — the crate graph, the call paths, the dependency rules and the C-ABI rationale.
- [developer/testing.md](developer/testing.md) — extension sets, the edition dependency-closure contract and the CI order.

### Architecture and the crate map

- [developer/architecture/api-namespaces.md](developer/architecture/api-namespaces.md) — the namespace rule: which names stay FreeCAD-compatible and which are FerroCAD-only.
- [developer/architecture/distribution.md](developer/architecture/distribution.md) — how the app runs and is packaged: payload, bundled runtime and artifacts.
- [developer/architecture/edition-publishing.md](developer/architecture/edition-publishing.md) — publishing `FerroCAD: Parametric` with its linked `Part`/OCCT binary.
- [developer/architecture/headless-scripting.md](developer/architecture/headless-scripting.md) — `ferrocadcmd`: running a Python script against the native modules with no window or GPU, and the conformance adapter it drives.
- [developer/architecture/host-backends.md](developer/architecture/host-backends.md) — hosts vs backends: the `AppBackend`/`ScriptHost` seam, the host-owned file verbs, the four runtime configurations (Rust, CPython, JS, wasm Python) and the dependency rules that keep them composable.
- [developer/architecture/kernel-state-sharing.md](developer/architecture/kernel-state-sharing.md) — the one-process-wide-core invariant, the state scopes, the linking options and decision, the supported compositions, and the deferred `PyCapsule` C-ABI.
- [developer/architecture/lineage-and-naming.md](developer/architecture/lineage-and-naming.md) — topological naming as a lineage layer rather than a kernel concern.
- [developer/architecture/macos.md](developer/architecture/macos.md) — why macOS is blocked upstream and the re-enable checklist.
- [developer/architecture/occt-bundling.md](developer/architecture/occt-bundling.md) — shipping OCCT like CPython: closure, payload layout, launcher and licensing.
- [developer/architecture/occt-integration.md](developer/architecture/occt-integration.md) — the `ferrocad_geom` seam, the `ferrocad_occt` backend and where Part sits.
- [developer/architecture/part-draft-layering.md](developer/architecture/part-draft-layering.md) — the Part/Draft/BIM layers and the analytic/B-Rep split.
- [developer/architecture/placement-model.md](developer/architecture/placement-model.md) — local vs placed geometry: where the transform lives, why a boolean needs one frame, and the rules that follow from FerroCAD baking placements into the stored shape.
- [developer/architecture/property-types.md](developer/architecture/property-types.md) — the C++ property registry and what it demands of the document-object SPI.
- [developer/architecture/property-value-extension.md](developer/architecture/property-value-extension.md) — how a module holds its own property value.
- [developer/architecture/python-bindings.md](developer/architecture/python-bindings.md) — the PyO3 binding design.
- [developer/architecture/python-api.md](developer/architecture/python-api.md) — one Python API, two interpreters: the shared doorways, the typed property protocol and the shared classes over them. The browser is a subset by construction, not an upstream parity target. Design record: [project/tasks/python-api.md](project/tasks/python-api.md).
- [developer/architecture/releasing.md](developer/architecture/releasing.md) — how a release is cut: crates.io, the tag and the artifacts.
- [developer/architecture/script-api.md](developer/architecture/script-api.md) — one doorway for four runtimes: the handle table, the namespace router, the value path, the protocol leaf and the schema/generation. Design record: [project/record/tasks/script-api.md](project/record/tasks/script-api.md).
- [developer/architecture/repackaging.md](developer/architecture/repackaging.md) — the one-shell/many-editions repackaging strategy.
- [developer/architecture/transactions.md](developer/architecture/transactions.md) — transactions and undo: which writes are recorded, why a type's derived mirror must be, and how `Label` fits.

### Viewport

- [developer/viewport/inventor-renderer.md](developer/viewport/inventor-renderer.md) — the Inventor scene core, the wgpu backend and the gpui viewport.
- [developer/viewport/inventor-plan.md](developer/viewport/inventor-plan.md) — the Inventor/Coin emulation roadmap and its per-item status.
- [developer/viewport/stage.md](developer/viewport/stage.md) — `ferrocad_stage`: the declarative stack, T0–T6 and the as-built sections.
- [developer/viewport/directives.md](developer/viewport/directives.md) — the neutral directives channel the renderer ignores and the viewport consumes.
- [developer/viewport/render-diagnostics.md](developer/viewport/render-diagnostics.md) — the `FERROCAD_TRACE`/`--trace` knobs and the black-frame investigation.

### Interaction

- [developer/interaction/axis-origin-grid.md](developer/interaction/axis-origin-grid.md) — the world triad, the ground/workplane grids, face frames and snapping.
- [developer/interaction/creation-loadout.md](developer/interaction/creation-loadout.md) — the Add hand: the action-bar split pill, the five creation categories, the in-place tool strip, the topology host and C1–C4.
- [developer/interaction/creation-pill-loadout.md](developer/interaction/creation-pill-loadout.md) — the Add/Modify seam: the shared topology scope, the context lock, the naming rules and the companion edits.
- [developer/interaction/gizmo-manipulators.md](developer/interaction/gizmo-manipulators.md) — the context-driven manipulator suite: the Spatial Transactor, F0 and edge dress-up.
- [developer/interaction/iconography.md](developer/interaction/iconography.md) — the pictogram contract: the upstream and IconMCP inventory, the curated mapping and the 24 glyphs FerroCAD draws.
- [developer/images/iconography/CREDITS.md](developer/images/iconography/CREDITS.md) — the gallery contact sheets' provenance: the upstream and IconMCP sources with their licences.
- [developer/interaction/input-components.md](developer/interaction/input-components.md) — the input widget architecture.
- [developer/interaction/navicube.md](developer/interaction/navicube.md) — the navigation cube: what it is upstream, the slice plan and the as-built map.
- [developer/interaction/navicube-spec.md](developer/interaction/navicube-spec.md) — the producer-neutral NaviCube specification.
- [developer/interaction/navicube-plan.md](developer/interaction/navicube-plan.md) — making the navigation cube producer-independent: the layering and V1–V4.
- [developer/interaction/navicube-gpui-design.md](developer/interaction/navicube-gpui-design.md) — the GPUI-native gyro-cube design and the D1–D5 plan.
- [developer/interaction/scene-lighting-presets.md](developer/interaction/scene-lighting-presets.md) — the compile-time scene/lighting bundles behind `Scene ▾`: the three preset token tables, the light rig, the toggles and the readout.
- [developer/interaction/selection-gizmos-and-forms.md](developer/interaction/selection-gizmos-and-forms.md) — the interaction state machine: selection, the wheel, gizmos and the floating form.
- [developer/interaction/topology-selection.md](developer/interaction/topology-selection.md) — the topology/selection seam, the tessellation contract and the F0 plan.
- [developer/interaction/transform-ux.md](developer/interaction/transform-ux.md) — transform modes, pivots, re-pivoting and push/pull.
- [developer/interaction/visual-language.md](developer/interaction/visual-language.md) — the tokens, the type scale, strokes and the idle → hover → drag state model.
- [developer/interaction/workplanes.md](developer/interaction/workplanes.md) — the workplane as a first-class state, the `WP` selector (no dot, label carries the state) and the three ways to bind a plane.

### Workbenches and tooling

- [developer/workbenches/actions-and-tools.md](developer/workbenches/actions-and-tools.md) — the workbench command model: registration, enablement, dialogs and the actions bar.
- [developer/workbenches/conformance.md](developer/workbenches/conformance.md) — running the upstream FreeCAD suite against the facade.
- [developer/workbenches/draft-tools.md](developer/workbenches/draft-tools.md) — the native Draft tool layer (Q4/Q5): Snapper, point sessions, line/wire and the snap bar.
- [developer/workbenches/sketch-constraints.md](developer/workbenches/sketch-constraints.md) — the sketch constraint model: the `ConstraintData` encoding, the Python API, the autoconstraint detection, and why `solve()` does not move geometry.
- [developer/workbenches/grid-overlay-plan.md](developer/workbenches/grid-overlay-plan.md) — the grid-overlay decisions, the `FerroCAD.Grid` API and G0–G6.
- [developer/workbenches/mod-providers.md](developer/workbenches/mod-providers.md) — how a mod declares its providers and how the active backend is chosen.
- [developer/workbenches/part-api-audit.md](developer/workbenches/part-api-audit.md) — the repeatable Part/OCCT API audit and its `--check` contract.
- [developer/workbenches/part-containers.md](developer/workbenches/part-containers.md) — the six boolean/compound objects: `Refine`, `MultiCommon.Behavior`, single-compound flattening, arity, lineage and the four commands.
- [developer/workbenches/part-shape-edits.md](developer/workbenches/part-shape-edits.md) — the sub-shape edit seam: `generalFuse`'s per-input images, `replaceShape`/`removeShape`, `Edge.Orientation` and the container extensions.
- [developer/workbenches/qt-strategy.md](developer/workbenches/qt-strategy.md) — running upstream workbench GUIs without Qt: the measured API and Q0–Q5.
- [developer/workbenches/screenshot-tool.md](developer/workbenches/screenshot-tool.md) — the three `tools/screenshot.py` scopes, the `tools/ui_shots.py` highlighted UI figures, the `tools/ui_gifs.py` interaction animations (Xephyr and headless Chrome), the snapshot spec and the GPU-free image manifest gate.
- [developer/workbenches/sculpt.md](developer/workbenches/sculpt.md) — the Sculpt bundle: the cage/skin document pair, the Catmull-Clark boundary rules, the patch construction and its measured convergence, the body roles and persistence.
- [developer/workbenches/simplecad.md](developer/workbenches/simplecad.md) — the external canvas-first app as a proving ground: the 88-module baseline, the scripted workflow gate and how to run both.
- [developer/workbenches/toy-workbench.md](developer/workbenches/toy-workbench.md) — the kernel-free reference edition and the template for a new workbench.

## Project documentation

Why the work is shaped this way, how it is tracked, and the measured record. This folder
is deliberately unstable: it changes with the work, and closed material is kept rather
than deleted.

- [project/README.md](project/README.md) — the folder landing page, reading order and the record rule.
- [project/ROADMAP.md](project/ROADMAP.md) — the three horizons and their exit criteria.
- [project/TODO-15-11-2026.md](project/TODO-15-11-2026.md) — the active backlog: the rotate/elongate cluster, solids/booleans and Draft, surface/subdivision, constraints with a bound solver, the manipulator tail and the platform remainder.
- [project/labels.md](project/labels.md) — what every `S1`, `P4`, `D0`, `T4` and `G1` means, and which program owns it.
- [project/backend-parity-status.md](project/backend-parity-status.md) — the measured current status of the four scripting runtimes: the capability matrix, what one implementation guarantees, the remaining surface gaps and the intentional non-goals.
- [project/occt-backend-parity-status.md](project/occt-backend-parity-status.md) — the same for the OCCT kernel doorways (native, wasm host, wasm web): one `OcctBackend`, the shared conformance suite, the ~45-op demand backlog and the intentional non-goals.

### Documentation system

- [README.md](README.md) — the short tour of the five folders and the reading paths.
- [project/documentation.md](project/documentation.md) — the documentation decision: audiences, Diátaxis, rustdoc-first and the folder rules.

### Direction and strategy

- [project/direction/rewrite-strategy.md](project/direction/rewrite-strategy.md) — the authoritative direction: why a Rust reimplementation, the risk register and the shape of the work.
- [project/direction/mvp-path.md](project/direction/mvp-path.md) — the headless engine MVP: definition, acceptance script and the A/B/C/D slice plan.
- [project/direction/app-shell-vision.md](project/direction/app-shell-vision.md) — the interactive window: the five pillars, the architecture and S1–S6.

### Ideation

Exploratory product ideas. They are hypotheses, not commitments or accepted designs.

- [project/ideation/README.md](project/ideation/README.md) — the ideation landing page and the rule for promoting an idea.
- [project/ideation/intent-and-automation.md](project/ideation/intent-and-automation.md) — the product thesis: design intent as a document object, lineage as explanations, constraint proposals, live context, and a local-first agent surface.
- [project/ideation/freecad-pain-points.md](project/ideation/freecad-pain-points.md) — a consolidated review of 13 recurring FreeCAD pain points, their upstream root causes, the FerroCAD response, and a validation plan.
- [project/ideation/surface-and-freeform-modelling.md](project/ideation/surface-and-freeform-modelling.md) — the built-in Surface workbench at the pinned upstream commit, the `Body` allow-list that keeps surfaces out of `PartDesign`, the fragmentation of surfacing across modules, upstream's draft FEP-0014 (Forms) cage workbench, and host/bundle/native options for shipping a freeform edition.

### Research notes

The folder landing page is the reading order for the spikes and assessments.

- [project/research/README.md](project/research/README.md) — the research landing page and reading order.
- [project/research/geometry-and-topology.md](project/research/geometry-and-topology.md) — topological sorting vs topological naming, and the seam for a future geometry engine.
- [project/research/tns-decoupling.md](project/research/tns-decoupling.md) — whether naming can be decoupled from the kernel: what is kernel-neutral today, what is unproven, and the criteria to promote it.
- [project/research/occt-history-spike.md](project/research/occt-history-spike.md) — the first OCCT history spike: what FreeCAD depends on and what it implies for the trait.
- [project/research/coin-bridge-reuse-assessment.md](project/research/coin-bridge-reuse-assessment.md) — the evidence behind the Coin3D and scene-graph decisions.
- [project/research/gpu-interop-assessment.md](project/research/gpu-interop-assessment.md) — zero-copy GPU presentation: the dma-buf hand-off, the fallback and the platform matrix.
- [project/research/upstream-dmabuf-issue.md](project/research/upstream-dmabuf-issue.md) — the single-dma-buf race filed as `bite-gpui/gpui_interop#1` and the residual symptom.
- [project/research/python-ui-research.md](project/research/python-ui-research.md) — Python scripting and a Python-built UI: the research behind the shell.
- [project/research/grid-overlay-bringup.md](project/research/grid-overlay-bringup.md) — a third-party Coin/GLSL addon as a shader/extraction fixture.
- [project/research/simplecad-bringup.md](project/research/simplecad-bringup.md) — SimpleCAD as the canvas-first proving ground: the measured tree and S0–S5.
- [project/research/p3-addon-surface-spike.md](project/research/p3-addon-surface-spike.md) — the Curves/SubD call surface measured headlessly: `Mesh::FeaturePython`, the patch/skin assembly, and the call shapes that had to change.
- [project/research/simplecad-loadout-mapping.md](project/research/simplecad-loadout-mapping.md) — every SimpleCAD command mapped onto the two hands: Add-hand categories, gates and strip fields, the Modify-hand slots, the three-bucket gap analysis and the order to wire the remainder.
- [project/research/wasm-wit-audit.md](project/research/wasm-wit-audit.md) — the Wasm/WIT boundary decision record: the kernel boundary is CI-only, the addon boundary is the real third-party surface, the cross-backend handle bug, the derived-mesh vs mesh-native distinction, and the pilot order.
- [project/research/wit-geometry-contract.md](project/research/wit-geometry-contract.md) — the product-shaped WIT contract for `GeometryBackend` refined against the real trait: error taxonomy from `FailureKind`, `mesh-view` is not implementable across the component boundary (use the binary FCMB body), and the product decisions before expanding past the five-op subset.
- [project/research/web-wasm-host.md](project/research/web-wasm-host.md) — a minimal wgpu/WebGL2 host for the wasm kernel: the verified repro, the browser's limits (no readback, one window) and the implementation it produced.
- [project/research/js-addons.md](project/research/js-addons.md) — JS and wasm workbench addons over the document API: why a second wasm module cannot share the document, the JSON protocol, the loader, and the wasm import ABI.
- [project/research/occt-8-upgrade.md](project/research/occt-8-upgrade.md) — what the OCCT 7.8 → 8.0.1 upgrade costs and buys, the first build on 8.0.1, and what stays unverified.
- [project/research/occt-8-api-audit.md](project/research/occt-8-api-audit.md) — the symbol-level audit of everything the binding crate reaches in OCCT 8.0.1, diffed against 7.8.1.

### Closed history

- [project/record/milestones.md](project/record/milestones.md) — the compact timeline and the current assessment.
- [project/record/2026-11-15-p5-document-half.md](project/record/2026-11-15-p5-document-half.md) — the document half split: `ferrocad_shell_doc` (kernel-free `DocumentBackend` plus the `DocumentEngine` trait), `ferrocad_shell_rust` reduced to `PartEngine`, the `part` feature the editions turn on, and the strict edition rule the base app and the toy now pass.
- [project/record/2026-11-15-p4-sketch-model.md](project/record/2026-11-15-p4-sketch-model.md) — the sketch model round: the constraint record and its Python surface, the stable geometry ids and construction flags behind it, the pure-Rust solver that replaced the PlanGCS plan, the three Part seams `Draft.make_sketch` needed, the `PropertyAngle` unit bug and the green Draft gate.
- [project/record/2026-11-14-p2-boolean-seam.md](project/record/2026-11-14-p2-boolean-seam.md) — the P2 boolean/seam round: one general-fuse build, vertex images, `Edge.Orientation`/`Placement`, the wire wrapper, `Face.addWire` and the circle frame, the signed boolean tolerance, and the reverted `close_holes` experiment.
- [project/record/2026-12-01-runtime-parity-round.md](project/record/2026-12-01-runtime-parity-round.md) — the runtime-parity round: the structural and cross-language gaps that closed, the shared Part/Mesh surface expansion, and the 2026-12-01 measurements (151 verbs, 51/107 shared `Part.Shape` names, 26/28 native Mesh names).
- [project/record/2026-11-13-november-round.md](project/record/2026-11-13-november-round.md) — the November round: the OCCT Rust boundary, the browser shell, the host/backend split, backend parity, the mod format, the two regressions found at rotation, and the manipulator editor round.
- [project/record/TODO-14-11-2026.md](project/record/TODO-14-11-2026.md) — the closed 2026-11-14 backlog: the manipulator day, the startup sample, the boolean containers, the sub-shape seam and the open P2–P6 work.
- [project/record/TODO-13-11-2026.md](project/record/TODO-13-11-2026.md) — the closed 2026-11-13 backlog: the SimpleCAD closure (P1), the two red gates, the image-path round and the open P2–P6 work.
- [project/record/TODO-31-10-2026.md](project/record/TODO-31-10-2026.md) — the closed 2026-10-31 backlog: the SimpleCAD slices, the platform remainder and the surface/sketcher plans.
- [project/record/TODO-29-10-2026.md](project/record/TODO-29-10-2026.md) — the closed 2026-10-29 backlog: the workplane hierarchy, datum planes, the grid and the SimpleCAD P1 closure.
- [project/record/2026-10-29-workplane-visual-hierarchy-and-grid.md](project/record/2026-10-29-workplane-visual-hierarchy-and-grid.md) — the round log for the workplane and grid work, including the four grid defects and their mechanisms.
- [project/record/2026-10-30-fan-out-todo-30.md](project/record/2026-10-30-fan-out-todo-30.md) — the six-stream fan-out over the 2026-10-30 backlog: seven corrected claims, the evidence-sized slices and the open unknowns.
- [project/record/2026-10-30-viewport-pick-and-fixed-pitch-grid.md](project/record/2026-10-30-viewport-pick-and-fixed-pitch-grid.md) — the 2026-10-30 code round: the unrenderable pick format, the image-path cost, the fixed-pitch grid fade and the Move session.
- [project/record/TODO-30-10-2026.md](project/record/TODO-30-10-2026.md) — the closed 2026-10-30 backlog: the SimpleCAD bring-up slices, the 3-D text workflow, the fan-out's re-filed sections and the platform remainder.
- [project/record/2026-10-30-transform-session-handoff.md](project/record/2026-10-30-transform-session-handoff.md) — the 2026-10-30 handoff: where the transform-session plan stands (A1 done, A2/U1 next), the decisions, the tree facts it rests on, and the pitfalls that cost time.
- [project/record/TODO-27-10-2026.md](project/record/TODO-27-10-2026.md) — the closed 2026-10-27 backlog: the kernel regimes, the SimpleCAD reconstruction fixes, the Draft import closure and the extension-set/CI split.
- [project/record/TODO-26-10-2026.md](project/record/TODO-26-10-2026.md) — the closed 2026-10-26 backlog: the interaction/gizmo layer, Draft, SimpleCAD and Mesh.
- [project/record/TODO-24-10-2026.md](project/record/TODO-24-10-2026.md) — the closed 2026-10-24 backlog: the element map, the OCCT seam, feature proxies and Qt Q0–Q5.
- [project/record/TODO-23-10-2026.md](project/record/TODO-23-10-2026.md) — the closed 2026-10-23 backlog: serializers, lineage, Links and Qt Q0–Q3b.
- [project/record/TODO-22-10-2026.md](project/record/TODO-22-10-2026.md) — the closed 2026-10-22 backlog: the Part conformance push, the headless `ViewObject` and the `.FCStd` reader.
- [project/record/TODO-21-10-2026.md](project/record/TODO-21-10-2026.md) — the closed 2026-10-21 backlog: the grid overlay, the Draft probe and the external mod repository.
- [project/record/2026-10-24-q4-q5-draft-tools.md](project/record/2026-10-24-q4-q5-draft-tools.md) — the closed Q4/Q5 round log for the native Draft tools.
- [project/record/incident-2026-10-21-session-crash.md](project/record/incident-2026-10-21-session-crash.md) — the post-mortem of the lost GNOME session: `systemd-oomd`, not the GPU or Wayland.

### Closed task specs

- [project/record/tasks/README.md](project/record/tasks/README.md) — the index of closed specs, by label and closing backlog.
- [project/record/tasks/d0-draft-import.md](project/record/tasks/d0-draft-import.md) — D0: import the headless Draft core.
- [project/record/tasks/dev-tools-window.md](project/record/tasks/dev-tools-window.md) — move the old tooling out of the main window into Dev Tools.
- [project/record/tasks/element-map-policy.md](project/record/tasks/element-map-policy.md) — the compound-cut element-map size gap (S6c).
- [project/record/tasks/format-serializers.md](project/record/tasks/format-serializers.md) — split document persistence into two independent serializers.
- [project/record/tasks/grid-visibility.md](project/record/tasks/grid-visibility.md) — the grid toggle only reached the native grid, not the Coin backend.
- [project/record/tasks/host-backends.md](project/record/tasks/host-backends.md) — the `S1–S8` plan that delivered the shell/backend split, the host file verbs, the four backends and the `ScriptHost` seam.
- [project/record/tasks/backend-parity.md](project/record/tasks/backend-parity.md) — the `B0–B21` ledger: one Gui app, one document half, the deleted legacy backend, the two script halves over one document, the fetched packs and the shared Coin scene core. Deferrals in §7.
- [project/record/tasks/brep-kernel-benchmark.md](project/record/tasks/brep-kernel-benchmark.md) — tier 2 of the kernel contract: 18 end-to-end B-rep cases (build → measure → downstream edit → STEP round-trip) over `GeometryBackend`, extending the shared conformance suite rather than a separate harness. K0–K6 landed, then the r3 hardening gate and the WIT door: native, the raw wasm host and WIT each grade 18/18, with `MayRefuse` cases kept as typed `Refused`.
- [project/record/tasks/tool-loadout.md](project/record/tasks/tool-loadout.md) — the loadout slots, `Select ▾`, narrowing and hover-to-arm (`U4–U6`).
- [project/record/tasks/transform-session.md](project/record/tasks/transform-session.md) — the cumulative transform session, the pill, the tape and the rotation lock (`A1–A3`, `U1–U3`); A0 is deferred.
- [project/record/tasks/wasm-shell.md](project/record/tasks/wasm-shell.md) — the browser shell (`M0–M6`): the crate split, the wasm build, the real shell in Chrome, the 3D viewport, a Part document, editing and `.FCStd` open/save.
- [project/record/tasks/kernel-state-sharing.md](project/record/tasks/kernel-state-sharing.md) — the kernel-state-sharing task and its K0–K2a slices.
- [project/record/tasks/script-api.md](project/record/tasks/script-api.md) — the `A–D` design record for one script doorway over four runtimes: the namespace router, the `dispatch` value path, the `ferrocad_protocol` leaf and the schema/manifest/JS-facade generation.
- [project/record/tasks/links.md](project/record/tasks/links.md) — `App::Link`, link arrays and their interlocks.
- [project/record/tasks/operation-failure-modelling.md](project/record/tasks/operation-failure-modelling.md) — the `F1–F6` typed-failure ledger: `OperationFailure::{InvalidGeometry, Kernel}` at the seam, the document record, the UI hold, containers keeping the last body, and the kernel-abort class (guards + checked `ferrocad_occt_cxx` 0.5.0).
- [project/record/tasks/mesh-module.md](project/record/tasks/mesh-module.md) — the `Mesh`/`MeshPart`/`Mesh::Feature` contract.
- [project/record/tasks/p2-architecture.md](project/record/tasks/p2-architecture.md) — P2: curves, Part/Draft layering, Qt and the SimpleCAD order.
- [project/record/tasks/part-feature-proxies.md](project/record/tasks/part-feature-proxies.md) — Python feature proxies (`Part::FeaturePython` and friends).
- [project/record/tasks/qt-reduction.md](project/record/tasks/qt-reduction.md) — taking Qt out of the paths that do not need it (Q0a–Q5).
- [project/record/tasks/settings-model.md](project/record/tasks/settings-model.md) — provider-advertised settings and the `Settings` tree.
- [project/record/tasks/toolbar-chrome.md](project/record/tasks/toolbar-chrome.md) — the viewport toolbar system and one home for grid settings.
- [project/record/tasks/viewport-event-routing.md](project/record/tasks/viewport-event-routing.md) — viewport event routing: occlusion and the settings card.
- [project/record/tasks/viewport-feedback-and-window-bounds.md](project/record/tasks/viewport-feedback-and-window-bounds.md) — viewport feedback and window-bounds correctness.

### Archive

- [project/record/archive/milestones-detail-2026-10.md](project/record/archive/milestones-detail-2026-10.md) — the M0–M4 slices, the restructure, the MVP and app-shell slices, and the M3 plan.
- [project/record/archive/TODO-26-detail-2026-10-26.md](project/record/archive/TODO-26-detail-2026-10-26.md) — the full 2026-10-26 round-by-round detail.
- [project/record/archive/TODO-23-detail-2026-10-23.md](project/record/archive/TODO-23-detail-2026-10-23.md) — the full 2026-10-23 round-by-round detail.
- [project/record/archive/TODO-22-detail-2026-10-22.md](project/record/archive/TODO-22-detail-2026-10-22.md) — the full 2026-10-22 round-by-round detail.
- [project/record/archive/TODO-21-detail-2026-10-21.md](project/record/archive/TODO-21-detail-2026-10-21.md) — the full 2026-10-21 round-by-round detail.

### Active task specs

- [project/tasks/README.md](project/tasks/README.md) — the active-spec policy and the current ones.
- [project/tasks/opening-a-large-model.md](project/tasks/opening-a-large-model.md) — the open-and-sync budget for a 41 MB assembly: what is left after the mesh-hop changes (OCCT's ASCII BRep restore and `BRepMesh`), why a coarser first mesh only recovers a third, and the order to fix it. Stages 1–5.
- [project/tasks/simplecad-bringup.md](project/tasks/simplecad-bringup.md) — the closed SC0–SC8 cut of the SimpleCAD bring-up, including `makeWireString` on the Rust text stack; the stable reference is [developer/workbenches/simplecad.md](developer/workbenches/simplecad.md).
- [project/tasks/text-and-3d-text.md](project/tasks/text-and-3d-text.md) — text boundaries: kernel-free outlines vs Part wires/faces, the wire→shell vs face→solid rule, and why there is no DPI or point size.
- [project/tasks/mod-events.md](project/tasks/mod-events.md) — the mod-facing event contract (stage E1): a fixed low-frequency event set the host advertises, explicit `FerroCAD.subscribe`, and why a mod-to-mod bus is deferred.
- [project/tasks/python-api.md](project/tasks/python-api.md) — the design record for one Python API over two bindings: the shared `ops`, the typed property protocol and read half, the shared registry handle, the guard, the remaining surface items and the measurements.
- [project/research/transform-session-compatibility.md](project/research/transform-session-compatibility.md) — the read-only recon behind the transform plans: what the tree already supports, the five structural changes, and what the plan got wrong.
- [project/tasks/ux-research.md](project/tasks/ux-research.md) — the interaction questions U1–U7, their evidence sources and the decision log.
- [project/tasks/creation-tools-ownership.md](project/tasks/creation-tools-ownership.md) — whether creation tools are a core default or an edition/mod choice, and how override precedence works.
- [project/tasks/polyline-vertex-editing-and-active-tool-hud.md](project/tasks/polyline-vertex-editing-and-active-tool-hud.md) — in-flight vertex editing inside the polyline tool, and one dielectric surface for every active action. Built; the numeric-entry tail is in P4.
- [project/tasks/workplanes.md](project/tasks/workplanes.md) — one workplane state, ephemeral face binding while drawing, and the `WP` menu as plane choices. Built; the remaining gaps are in P4 SK4.
- [project/tasks/stroke-units.md](project/tasks/stroke-units.md) — the recorded decision that viewport strokes are device pixels, the rejected logical-pixel option, and the plan for reopening it.
