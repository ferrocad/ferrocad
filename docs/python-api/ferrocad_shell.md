# `ferrocad_shell`

The host bridge the shell calls. Not upstream API: it is how FerroCAD's window (and `tools/userdocs.py`) drive the facade.

> **Generated page.** `tools/api_docs.py` reads this API from the
> module itself. Do not edit it by hand.

App-shell helpers used by the FerroCAD shell library.

_Every entry point returns a JSON string._

## Functions

| Function | Summary |
| --- | --- |
| `activate_document(name: str) -> str` | Make one open document active: the host bridge's verb. |
| `activate_workbench(payload_json: str) -> str` | Activate a workbench by name and return the catalogue. |
| `active_document() -> str` | The active document's name, as JSON (``""`` when none is open). |
| `add_namespace(name: str, value) -> None` | Expose ``value`` to the console under ``name``. |
| `appearance_view() -> str` | The appearance policy the shell should apply at boot, as JSON. |
| `axis_summary() -> str` | The axis's provider and stem size for the shell's popover. |
| `bootstrap(doc_name: str = 'Untitled') -> str` | Start with an empty document and report host status. |
| `close_document(name: str) -> str` | Close a document by name. |
| `commands() -> str` | The registered workbench commands, with resources and live state, as JSON. |
| `dialog_accept(payload_json: str) -> str` | Accept an open dialog: ``{"token": ..., "values": {...}}``. |
| `dialog_cancel(token: str) -> str` | Cancel an open dialog and drop its token. |
| `display_surface() -> str` | Whether this edition draws the document itself, as JSON. |
| `evaluate(code: str) -> str` | Evaluate one console line, capturing stdout/stderr and any traceback. |
| `gpu_adapter() -> str` | The persisted viewport GPU adapter setting (``auto`` by default). |
| `grid_summary() -> str` | The grid's provider and spacing for the shell's popover. |
| `hello() -> str` | A first console line, proving the interpreter is live. |
| `interaction(object_name: str, manipulator: str, action: str, element: str, values_json: str, host_json: str = '') -> str` | Apply a manipulator commit through the module that supports it. |
| `load_sample(sample_id: str) -> str` | Build one registered sample in a new document and make it active. |
| `load_workbench_sources(payload_json: str = '[]') -> str` | Load workbench scripts **from data**: a fetched mod pack, with no filesystem. |
| `load_workbenches(dirs_json: str = '[]') -> str` | Best-effort workbench loading. |
| `manipulator_probe(payload_json: str) -> str` | What a workbench's kernel knows about one manipulator on one element, as JSON. |
| `manipulator_specs(payload_json: str) -> str` | The handles the mods declare for the shell's current selection, as JSON. |
| `model_tree() -> str` | Documents and their objects, for the inspector pane. |
| `open_document(path: str) -> str` | Open a saved document and make it active (the ``--open`` path). |
| `properties(object_name: str) -> str` | Property rows for one object, for the property editor pane. |
| `provider_features() -> str` | Every registered provider feature, with its backends and active flag. |
| `provider_skin(payload_json: str) -> str` | One feature's provider-supplied WGSL source, for the shell to build. |
| `refresh_providers(feature: str) -> str` | Ask a feature's active backend to re-read the shared state. |
| `register_sample(sample_id: str, label: str, description: str, build, *, ops: int = 0, size=None) -> None` | Offer a sample in the shell's Samples popover. |
| `release_provider(feature: str) -> str` | Deactivate a feature's applied provider without selecting another. |
| `run_command(name: str) -> str` | Invoke a workbench command by id; returns ``{ok, status?, dialog?, token?}``. |
| `samples() -> str` | The registered samples as JSON, in registration order. |
| `save_document(path: str) -> str` | Save the active document to ``path`` (the shell picked it). |
| `set_gpu_adapter(payload_json: str) -> str` | Persist the viewport's GPU adapter choice from the Dev Tools panel. |
| `set_property(object_name: str, prop: str, text: str) -> str` | Set one property from its editor string, in a named transaction. |
| `set_provider(payload_json: str) -> str` | Switch one feature's active provider from the shell's popover. |
| `set_selection(pairs_json: str) -> str` | Replace ``FreeCADGui.Selection`` with the shell's selection. |
| `set_view_state(state_json: str) -> str` | Mirror the shell's presentation state to ``FerroCADGui.ViewState``. |
| `set_visibility(payload_json: str) -> str` | Toggle or set one object's visibility: the host bridge's verb. |
| `stage_meshes() -> str` | The tessellated shapes the viewport draws, as JSON. |
| `stage_meshes_typed(have_json: str = '[]') -> list` | The same rows as :func:`stage_meshes`, unserialized. |
| `take_selection_requests() -> str` | Drain the writes a script queued on ``FreeCADGui.Selection``. |
| `tool_bridge(name: str)` | The ``ferrocad_stage.Tool`` that forwards viewport input to ``name``. |
| `tool_command(name: str, verb: str) -> bool` | Send a session verb (``cancel``/``finish``) to a Python-backed tool. |
| `workbenches() -> str` | Every registered workbench and what it declares, as JSON. |

## Values

| Name | Summary / value |
| --- | --- |
| `DRAFT_TOOL` | 'draft' |
| `PYTHON_TOOL_PREFIX` | 'python:' |
