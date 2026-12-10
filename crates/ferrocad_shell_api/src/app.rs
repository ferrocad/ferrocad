//! The `AppBackend` seam: the contract between the shell and its engine.
//!
//! The shell is platform-neutral but not engine-neutral: it paints a model tree, a
//! property inspector and a 3D stage, and something has to produce those. Natively
//! that something is the embedded CPython interpreter (the `FreeCAD` facade); in
//! the browser it is a Rust backend over `ferrocad_core`.
//!
//! The contract lives in this crate because it is *shared*: the shell implements
//! the UI, a host implements the trait, and neither half owns the vocabulary. The
//! methods return **UI-ready view models** (see [`crate::types`]), never raw document
//! objects. They are distinct from `ferrocad_core::Document`, which has no notion of
//! a panel row or a toolbar command.
//!
//! # Threading
//!
//! No `Send`: GPUI is single-threaded and the backend is touched from the UI thread
//! only. The shell stores it as a GPUI `Global` (see `ferrocad_shell_core::app`).
//!
//! # Defaults
//!
//! Every method has a default: a read-only backend (the first browser milestone)
//! implements only what it can answer. A host that installs no backend at all still
//! renders a window; the shell's wrappers report the missing backend.

use ferrocad_inventor::{EventListener, Scene};
use ferrocad_stage::{InteractionCommit, Tool};
use ferrocad_types::Vector3;

use crate::capability::DocumentGrant;
use crate::commands::{CommandInfo, CommandOutcome};
use crate::display::StageMesh;
use crate::events::DocumentEvent;
use crate::selection::SelectionItem;
use crate::settings::SettingValue;
use crate::types::{
    ApplyResult, AxisSummary, Bootstrap, DocumentNode, EvalResult, GpuPreferenceOutcome,
    GridSummary, ManipulatorProbe, OpenedDocument, PropRow, ProviderFeature, SampleInfo,
    SelectionRequest, SetResult, VisibilityOutcome, WorkbenchReport,
};
use crate::view::ViewState;

/// The engine behind the shell.
///
/// Reads take `&self`; anything that can change the document takes `&mut self`.
///
/// This is the **document** half only. A backend that also has a scripting runtime
/// exposes it separately, through [`script_host`](Self::script_host) — see
/// [`ScriptHost`]. The two halves are disjoint so a Rust document backend is not
/// asked to pretend it has an interpreter.
pub trait AppBackend {
    // --- boot -----------------------------------------------------------------

    /// Boot the engine and describe the sample document it created.
    fn bootstrap(&mut self) -> Result<Bootstrap, String> {
        // A script half that owns the engine boots it: the interpreter starts and
        // creates (or adopts) the document here, not in a constructor, so a host can
        // compose the backend before anything has run.
        if let Some(host) = self.script_host() {
            if let Some(boot) = host.bootstrap()? {
                return Ok(boot);
            }
        }
        Ok(Bootstrap {
            version: env!("CARGO_PKG_VERSION").to_string(),
            backend: "unavailable".to_string(),
            document: "Untitled".to_string(),
        })
    }

    /// Apply the document the host asked to open at boot, if any.
    fn open_startup_document(
        &mut self,
        boot: &mut Bootstrap,
    ) -> Result<Option<OpenedDocument>, String> {
        match self.script_host() {
            Some(host) => host.open_startup_document(boot),
            None => Ok(None),
        }
    }

    /// The samples the edition registered for the shell's Samples pill.
    fn samples(&self) -> Result<Vec<SampleInfo>, String> {
        match self.script_host() {
            Some(host) => host.samples(),
            None => Ok(Vec::new()),
        }
    }

    /// Build one registered sample in a new document and make it active.
    fn load_sample(&mut self, id: &str) -> Result<OpenedDocument, String> {
        match self.script_host() {
            Some(host) => host.load_sample(id),
            None => Err("samples are not available in this build".to_string()),
        }
    }

    /// Replace the active document with one the host decoded from bytes.
    ///
    /// The browser host owns the file picker, so it hands over the file's name (for
    /// the title and the next save) and its bytes (`ferrocad_core::fcstd`); a backend
    /// that owns paths can leave this at the refusal.
    fn open_document(&mut self, _name: &str, _bytes: &[u8]) -> Result<OpenedDocument, String> {
        Err("opening a document is not supported by this backend".to_string())
    }

    /// Serialize the active document for the host to save.
    ///
    /// The host writes the bytes (a browser download); the format is the backend's.
    fn save_document(&self) -> Result<Vec<u8>, String> {
        Err("saving a document is not supported by this backend".to_string())
    }

    /// Open a document from a path the host picked in its file dialog.
    ///
    /// The default reads the bytes and hands them to
    /// [`open_document`](Self::open_document); a backend that owns a
    /// filesystem-aware engine (the embedded interpreter) overrides it so the
    /// document keeps its real file name — and a later save goes back to the same
    /// file instead of prompting again.
    ///
    /// The shell calls this only on a native host: the browser has no paths.
    fn open_path(&mut self, path: &std::path::Path) -> Result<OpenedDocument, String> {
        // A path-aware script half reads the file itself: it is the only half that
        // knows every serialisation the app accepts (`.FCStd`, the native
        // `.ferrocad`, a startup `.py`).
        if let Some(result) = self.script_host().and_then(|host| host.open_path(path)) {
            return result;
        }
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string());
        self.open_document(&name, &bytes)
    }

    /// Save the active document to a path the host picked.
    ///
    /// The default serializes with [`save_document`](Self::save_document) and
    /// writes the bytes; a path-aware backend overrides it.
    fn save_path(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(result) = self.script_host().and_then(|host| host.save_path(path)) {
            return result;
        }
        let bytes = self.save_document()?;
        std::fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
    }

    /// Make one open document active.
    ///
    /// The Gui app notices a switch: a provider detaches its per-document effects from
    /// the outgoing document and attaches them to the incoming one. A backend with a
    /// script half therefore asks it first (see [`ScriptHost::activate_document`]) and
    /// only moves its own active marker when there is none.
    fn activate_document(&mut self, _name: &str) -> Result<(), String> {
        Err("switching documents is not supported by this backend".to_string())
    }

    /// The console's greeting line.
    fn hello(&self) -> Result<String, String> {
        if let Some(line) = self
            .script_host()
            .and_then(|host| host.hello().ok())
            .flatten()
        {
            return Ok(line);
        }
        Ok("FerroCAD shell · no engine backend".to_string())
    }

    /// Load workbench (`Init.py`/`InitGui.py`) scripts. Best-effort.
    fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
        match self.script_host() {
            Some(host) => host.load_workbenches(),
            None => Ok(WorkbenchReport::default()),
        }
    }

    /// Load one workbench **pack** the host fetched, rather than scanned.
    ///
    /// `pack` is one pack document exactly as `tools/mods_pack.py` writes it —
    /// `{"name", "version", "files": {…}}` — **not** the entry list the script side
    /// runs. Flattening the two entry scripts out of `files` is the script half's job
    /// (`ferrocad_python_host`), so a host decodes nothing itself.
    ///
    /// This is the no-filesystem path (B19): the browser has no `mods/` tree to scan,
    /// but it can `fetch`, so [`load_workbenches`](Self::load_workbenches) cannot run
    /// there. The default loads nothing, which is the honest answer for a half with no
    /// data loader. A malformed pack is an `Err`; a *script* that raises is recorded in
    /// the report, never an `Err` — one broken mod must not cost the others.
    fn load_workbench_pack(&self, _pack: &str) -> Result<WorkbenchReport, String> {
        Ok(WorkbenchReport::default())
    }

    // --- view models ----------------------------------------------------------

    fn model_tree(&self) -> Result<Vec<DocumentNode>, String> {
        Ok(Vec::new())
    }

    fn properties(&self, _object: &str) -> Result<Vec<PropRow>, String> {
        Ok(Vec::new())
    }

    /// The typed rebuild failure an object currently carries, if any.
    ///
    /// The shell renders the class, the reason and the recovery from this value; it
    /// never infers them from a status string. A backend with no typed failures answers
    /// `None` (the safe default).
    fn object_failure(&self, _object: &str) -> Option<crate::types::FailureView> {
        None
    }

    fn stage_meshes(&self) -> Result<Vec<StageMesh>, String> {
        Ok(Vec::new())
    }

    fn commands(&self) -> Result<Vec<CommandInfo>, String> {
        Ok(Vec::new())
    }

    /// The appearance the edition's preset resolves to, as a command outcome whose
    /// `view` the boot path applies.
    fn appearance_view(&self) -> Result<CommandOutcome, String> {
        if let Some(outcome) = self.script_host().and_then(|host| host.appearance_view()) {
            return Ok(outcome);
        }
        Ok(CommandOutcome::default())
    }

    // --- view state and selection --------------------------------------------

    /// Mirror the shell's presentation state to the engine's view facade.
    fn set_view_state(&self, _state: &ViewState) -> Result<(), String> {
        Ok(())
    }

    /// Mirror the shell's selection to the engine's selection facade.
    fn set_selection(&self, _items: &[SelectionItem]) -> Result<(), String> {
        Ok(())
    }

    /// Show or hide an object. `visible` is `None` to toggle the current state.
    ///
    /// The backend owns what visibility *is* — the native one writes a document
    /// `Visibility` property, the browser one a headless view state — and answers with
    /// the state that now applies. A backend that cannot change it leaves the default.
    fn set_visibility(
        &mut self,
        _object: &str,
        _visible: Option<bool>,
    ) -> Result<VisibilityOutcome, String> {
        Err("visibility is not supported by this backend".to_string())
    }

    /// Drain the selection writes a script queued.
    fn take_selection_requests(&mut self) -> Result<Vec<SelectionRequest>, String> {
        Ok(self
            .script_host()
            .map(|host| host.take_selection_requests())
            .unwrap_or_default())
    }

    // --- scripting ------------------------------------------------------------

    /// The scripting half, when this backend has an interpreter.
    ///
    /// `ferrocad_shell_rust` has none and returns the default; the Python backend
    /// returns `Some(self)`. The scripting methods below forward here, so a host that
    /// overrides nothing reports "not available" instead of pretending.
    fn script_host(&self) -> Option<&dyn ScriptHost> {
        None
    }

    /// Evaluate a console line.
    fn evaluate(&self, code: &str) -> Result<EvalResult, String> {
        match self.script_host() {
            Some(host) => host.evaluate(code),
            None => Err("scripting is not available in this build".to_string()),
        }
    }

    fn rotation_quaternion(&self, _object: &str) -> Option<[f64; 4]> {
        None
    }

    /// Resolve a scripted interactive tool (`python:<name>`) to its native handle.
    fn tool(&self, name: &str) -> Result<Box<dyn Tool>, String> {
        match self.script_host() {
            Some(host) => host.tool(name),
            None => Err("scripted tools are not available in this build".to_string()),
        }
    }

    /// Send a session verb (`cancel`/`finish`) to a scripted tool.
    fn tool_command(&self, name: &str, verb: &str) -> bool {
        self.script_host()
            .is_some_and(|host| host.tool_command(name, verb))
    }

    // --- editing --------------------------------------------------------------

    fn set_property(
        &mut self,
        _object: &str,
        _property: &str,
        _value: &str,
    ) -> Result<SetResult, String> {
        Ok(SetResult {
            ok: false,
            error: "not supported".to_string(),
            view: None,
        })
    }

    fn run_command(&mut self, _id: &str) -> Result<CommandOutcome, String> {
        Ok(CommandOutcome::default())
    }

    fn set_provider(&mut self, feature: &str, backend: &str) -> Result<CommandOutcome, String> {
        if let Some(outcome) = self
            .script_host()
            .and_then(|host| host.set_provider(feature, backend))
        {
            return Ok(outcome);
        }
        Ok(CommandOutcome::default())
    }

    fn refresh_providers(&mut self, feature: &str) -> Result<CommandOutcome, String> {
        if let Some(outcome) = self
            .script_host()
            .and_then(|host| host.refresh_providers(feature))
        {
            return Ok(outcome);
        }
        Ok(CommandOutcome::default())
    }

    fn dialog_accept(
        &mut self,
        token: &str,
        values: &serde_json::Value,
    ) -> Result<CommandOutcome, String> {
        if let Some(outcome) = self
            .script_host()
            .and_then(|host| host.dialog_accept(token, values))
        {
            return Ok(outcome);
        }
        Ok(CommandOutcome::default())
    }

    fn dialog_cancel(&mut self, token: &str) -> Result<CommandOutcome, String> {
        if let Some(outcome) = self
            .script_host()
            .and_then(|host| host.dialog_cancel(token))
        {
            return Ok(outcome);
        }
        Ok(CommandOutcome::default())
    }

    fn add_datum_plane(
        &mut self,
        origin: Vector3,
        u: Vector3,
        v: Vector3,
    ) -> Result<String, String> {
        // Datum geometry is the workbench's: only a script half knows how to build
        // one for its app's feature type.
        if let Some(result) = self
            .script_host()
            .and_then(|host| host.add_datum_plane(origin, u, v))
        {
            return result;
        }
        Err("not supported".to_string())
    }

    fn manipulator_specs(
        &self,
        object: &str,
        element: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, String> {
        Ok(self
            .script_host()
            .and_then(|host| host.manipulator_specs(object, element))
            .unwrap_or_default())
    }

    fn apply_interaction(
        &mut self,
        _commit: &InteractionCommit,
        _object: &str,
    ) -> Result<ApplyResult, String> {
        Ok(ApplyResult {
            ok: false,
            error: "not supported".to_string(),
            failure: None,
        })
    }

    fn manipulator_probe(
        &mut self,
        object: &str,
        element: Option<&str>,
        manipulator: &str,
    ) -> Result<Option<ManipulatorProbe>, String> {
        // The kernel is the workbench's: a script half that owns it answers; one that does
        // not says so, and the host keeps its geometric range.
        if let Some(result) = self
            .script_host()
            .and_then(|host| host.manipulator_probe(object, element, manipulator))
        {
            return result;
        }
        Ok(None)
    }

    // --- providers and GPU ----------------------------------------------------

    fn grid_summary(&self) -> Result<GridSummary, String> {
        Ok(self
            .script_host()
            .and_then(|host| host.grid_summary())
            .unwrap_or_default())
    }

    fn axis_summary(&self) -> Result<AxisSummary, String> {
        Ok(self
            .script_host()
            .and_then(|host| host.axis_summary())
            .unwrap_or_default())
    }

    fn provider_features(&self) -> Result<Vec<ProviderFeature>, String> {
        Ok(self
            .script_host()
            .map(|host| host.provider_features())
            .unwrap_or_default())
    }

    fn provider_skin(&self, feature: &str) -> Result<Option<String>, String> {
        Ok(self
            .script_host()
            .and_then(|host| host.provider_skin(feature)))
    }

    fn gpu_adapter(&self) -> Result<String, String> {
        Ok(self
            .script_host()
            .and_then(|host| host.gpu_adapter())
            .unwrap_or_else(|| "auto".to_string()))
    }

    fn set_gpu_adapter(&mut self, value: &str) -> Result<GpuPreferenceOutcome, String> {
        if let Some(outcome) = self
            .script_host()
            .and_then(|host| host.set_gpu_adapter(value))
        {
            return Ok(outcome);
        }
        Ok(GpuPreferenceOutcome {
            ok: true,
            value: value.to_string(),
            error: String::new(),
        })
    }

    // --- scene and events -----------------------------------------------------

    /// The `pivy.coin`-style scene the viewport falls back to when the stage is empty.
    ///
    /// This is a **scripting** capability (the host runs a script to build the
    /// scene), so only a [`ScriptHost`] answers it; a document backend gets the empty
    /// scene, which is what the shell already treats as "nothing to fall back to".
    fn inventor_scene(&self) -> Result<Scene, String> {
        match self.script_host() {
            Some(host) => host.inventor_scene(),
            None => Ok(Scene::default()),
        }
    }

    /// The listener that forwards viewport events to the engine's callbacks.
    fn event_listener(&self) -> Box<dyn EventListener> {
        match self.script_host() {
            Some(host) => host.event_listener(),
            None => Box::new(NoopListener),
        }
    }
}

/// The scripting half of a backend: an interpreter and what it exposes.
///
/// It is a separate trait because it is **optional**: a backend with no interpreter
/// (`ferrocad_shell_rust`) implements [`AppBackend`] alone, and the shell finds this
/// half through [`AppBackend::script_host`]. Keeping it here — rather than behind a
/// `cfg` or a second registry — is what lets the shell write one code path.
///
/// Every method takes `&self`: a host that needs mutable state guards it internally
/// (the embedded interpreter does, on its own lock). None of these touch the document
/// model; that is [`AppBackend`]'s half.
pub trait ScriptHost {
    /// Evaluate a console line, returning what it printed.
    fn evaluate(&self, code: &str) -> Result<EvalResult, String>;

    /// Load workbench (`Init.py`/`InitGui.py`) scripts. Best-effort.
    fn load_workbenches(&self) -> Result<WorkbenchReport, String>;

    /// Load one workbench **pack** from data: the no-filesystem path (B19).
    ///
    /// `pack` is one **pack document** as `tools/mods_pack.py` writes it —
    /// `{"name": "Fasteners", "version": 1, "files": {"Init.py": …, "InitGui.py": …}}`
    /// — and not the entry list the loader runs. The half that has a data loader
    /// flattens `files` to its entries (`Init.py` then `InitGui.py`, every other key
    /// skipped) and executes them with the same rules as
    /// [`load_workbenches`](Self::load_workbenches).
    ///
    /// A malformed pack is an `Err` naming the problem; a *script* inside it that raises
    /// is recorded in the report, never an `Err`. The default loads nothing, which is
    /// what a half with no data loader (a JS surface, the document half alone) answers.
    fn load_workbench_pack(&self, _pack: &str) -> Result<WorkbenchReport, String> {
        Ok(WorkbenchReport::default())
    }

    /// Resolve a scripted interactive tool (`python:<name>`) to its native handle.
    fn tool(&self, name: &str) -> Result<Box<dyn Tool>, String>;

    /// Send a session verb (`cancel`/`finish`) to a scripted tool.
    fn tool_command(&self, name: &str, verb: &str) -> bool;

    /// The `pivy.coin`-style scene the viewport falls back to when the stage is empty.
    ///
    /// The compatibility path for a workbench that builds its own Coin tree
    /// (`ActiveView.getSceneGraph().addChild(...)`): the facade extracts that tree, so a
    /// script's nodes still reach the screen. A later stage replaces this with
    /// stage-native overlays; until then it is the same capability under a new trait.
    fn inventor_scene(&self) -> Result<Scene, String>;

    /// The listener that forwards viewport events to the script's callbacks.
    ///
    /// This is what makes `ActiveView.addEventCallbackPivy` work: the listener
    /// dispatches to the `SoEventCallback` callables the script registered.
    fn event_listener(&self) -> Box<dyn EventListener>;

    // --- boot and paths -------------------------------------------------------
    //
    // The document half cannot boot an engine it does not have, and it cannot read a
    // file format it does not know. The script half can do both, so it answers first
    // and the backend keeps its own behaviour as the fallback.

    /// Boot the engine, and describe the document it created.
    ///
    /// `None` means "this surface boots nothing": the backend builds its own sample.
    /// This runs before anything else in `Shell::boot_with` — before the model tree
    /// and before the workbenches — so it is where an interpreter that owns the
    /// document has to start.
    fn bootstrap(&self) -> Result<Option<Bootstrap>, String> {
        Ok(None)
    }

    /// Open the document `--open` asked for, and make it active.
    ///
    /// `boot` is what [`bootstrap`](Self::bootstrap) reported, so the surface can drop
    /// the sample document it just made.
    fn open_startup_document(
        &self,
        _boot: &mut Bootstrap,
    ) -> Result<Option<OpenedDocument>, String> {
        Ok(None)
    }

    /// The samples the app script registered for the shell's Samples pill.
    ///
    /// The default is none: a half with no builder (the document half alone, or a
    /// read-only scripting surface) offers no rows rather than rows that cannot load.
    fn samples(&self) -> Result<Vec<crate::types::SampleInfo>, String> {
        Ok(Vec::new())
    }

    /// Build one registered sample in a new document and make it active.
    fn load_sample(&self, _id: &str) -> Result<OpenedDocument, String> {
        Err("samples are not available in this build".to_string())
    }

    /// Open a file by path, in whatever format this app accepts.
    ///
    /// `None` when this surface has no filesystem of its own (the browser's JS host).
    fn open_path(&self, _path: &std::path::Path) -> Option<Result<OpenedDocument, String>> {
        None
    }

    /// Save the active document to a path.
    ///
    /// `None` when this surface has no filesystem of its own.
    fn save_path(&self, _path: &std::path::Path) -> Option<Result<(), String>> {
        None
    }

    /// Make one open document active, when this surface owns the lifecycle.
    ///
    /// Activation is a Gui-app event upstream: the outgoing document gets
    /// `deactivated` and the incoming one `activated`, which is what makes a provider
    /// detach and attach its per-document effects. `None` means this surface has no
    /// document lifecycle to run, and the backend moves its own active marker.
    fn activate_document(&self, _name: &str) -> Option<Result<(), String>> {
        None
    }

    /// The console's greeting line, when the script surface has its own.
    fn hello(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// What this half may do to the document.
    ///
    /// [`DocumentGrant::ReadWrite`] by default: a half compiled into the host shares the
    /// document it was linked with, which is true of the embedded CPython and of the page.
    /// A half that reaches the document through a narrower path than the engine overrides
    /// this — the browser's RustPython can only read — and that value is what a mod
    /// manifest's request is checked against.
    fn document_grant(&self) -> DocumentGrant {
        DocumentGrant::ReadWrite
    }

    // --- what a script owns inside the document -------------------------------

    /// The stage the app's display provider builds.
    ///
    /// A display hook answers more than the document does: the object's
    /// `DisplayMode` (wireframe, shaded-with-edges), a datum plane's translucent
    /// card, and any object whose mesh is not the OCCT `Shape` at all. `None` means
    /// "no display hook": the backend tessellates the document's shapes itself.
    ///
    /// `have` names the objects the backend already built from their `Shape`. The
    /// hook should not tessellate those again — on a large document that copy through
    /// the interpreter is the whole cost of a sync (measured at 1.3 s for 1.24 M
    /// triangles, against 35 ms for the same rows built in Rust). It may still answer
    /// for one it wants to draw differently; the backend replaces its own row for that
    /// object by name.
    fn stage_meshes(&self, _have: &[&str]) -> Option<Result<Vec<StageMesh>, String>> {
        None
    }

    /// Apply an interaction the script's own manipulator produced.
    ///
    /// The edit a manipulator implies belongs to the module that registered a provider
    /// for it — a workbench's dress-up arc (the Part fillet, a BIM grip) or the generic
    /// `transform`/`apply` gizmo, which a mod may take over so its own placement edit
    /// and undo label are the ones the user sees. `None` means no provider owns this
    /// commit, and the document half's own arm runs (the `runtime=plain` fallback).
    fn apply_interaction(&self, _commit: &InteractionCommit, _object: &str) -> Option<ApplyResult> {
        None
    }

    /// Create a datum plane and return the object's name.
    ///
    /// `None` when the surface does not own datum geometry.
    fn add_datum_plane(
        &self,
        _origin: Vector3,
        _u: Vector3,
        _v: Vector3,
    ) -> Option<Result<String, String>> {
        None
    }

    // --- extension hooks ------------------------------------------------------
    //
    // A document backend answers these from its document; a script surface may own
    // some of the answers instead. Each hook says which case it is by returning
    // `None` (or nothing), and the backend asks it **before** its own answer — which
    // is what lets a synthetic node the document has never heard of, such as
    // `Settings/Grid`, resolve at all.

    /// Tree nodes the script appends to the document's own.
    ///
    /// The native path's synthetic `Settings/<Feature>` roots are this: they live in
    /// the provider registry, not in the document, and the model tree shows them like
    /// objects. Empty for a script that owns none.
    fn extra_tree_nodes(&self) -> Vec<DocumentNode> {
        Vec::new()
    }

    /// The rows for an object the script owns, if it owns this one.
    ///
    /// Asked before the document is, so `Some` means "this is mine" — including the
    /// empty list a script-owned node with no rows of its own returns.
    fn extra_properties(&self, _object: &str) -> Option<Vec<PropRow>> {
        None
    }

    /// Write a property on an object the script owns.
    ///
    /// `None` means the object is the document's and the backend writes it. A refusal
    /// is a `SetResult` with `ok: false`, not an absence: the script answered, it just
    /// said no.
    fn set_extra_property(
        &self,
        _object: &str,
        _property: &str,
        _value: &str,
    ) -> Option<SetResult> {
        None
    }

    /// The shell's selection changed: mirror it into the script's facade.
    ///
    /// A notification, not a query — the write has already happened when it arrives,
    /// so there is nothing to return.
    fn on_selection_changed(&self, _items: &[SelectionItem]) {}

    /// Drain the selection writes a script queued.
    ///
    /// The other direction of [`on_selection_changed`](Self::on_selection_changed):
    /// `FreeCADGui.Selection.addSelection(...)` in a command does not run during
    /// `set_selection`, so it lands in a queue the shell drains on its next frame.
    fn take_selection_requests(&self) -> Vec<SelectionRequest> {
        Vec::new()
    }

    /// The shell's presentation state changed: mirror it into the script's facade.
    ///
    /// What a `FreeCADGui` command reads to answer `IsChecked`.
    fn on_view_state_changed(&self, _state: &ViewState) {}

    /// Seed one host-store value into the script's own parameter store.
    ///
    /// The browser's Python parameter store is memory-only, so a settings file imported
    /// into the host store would otherwise be invisible to `FerroCAD.Grid`/`Axis` and the
    /// provider registry. A host with no parameter store leaves the default.
    fn set_setting(&self, _group: &str, _name: &str, _value: &SettingValue) {}

    /// The document changed: announce one edit, then its recompute.
    ///
    /// A notification, not a query — the transaction has committed (for
    /// `document.edited`) or `recompute()` has returned (for
    /// `document.recomputed`) before this arrives, so there is nothing to return.
    /// The host emits once per edit, never per property write and never for a
    /// refused write; the vocabulary is [`DocumentEvent::IDS`].
    fn on_document_event(&self, _event: &DocumentEvent) {}

    /// The appearance preset the edition resolves to, when the script owns it.
    ///
    /// The boot path applies the returned outcome's `view`.
    fn appearance_view(&self) -> Option<CommandOutcome> {
        None
    }

    /// The active grid provider's summary, when the script owns the grid.
    fn grid_summary(&self) -> Option<GridSummary> {
        None
    }

    /// The active axis provider's summary, when the script owns the axes.
    fn axis_summary(&self) -> Option<AxisSummary> {
        None
    }

    /// The provider features the script registered, as the Dev Tools panel lists them.
    fn provider_features(&self) -> Vec<ProviderFeature> {
        Vec::new()
    }

    /// Switch `feature` to `backend`. `None` when the script knows neither.
    fn set_provider(&self, _feature: &str, _backend: &str) -> Option<CommandOutcome> {
        None
    }

    /// Deactivate `feature`'s applied backend without selecting another one.
    ///
    /// The chain calls this on a host that is losing a feature to a backend it does
    /// not list: the host runs its own `deactivate` (removing an overlay, releasing a
    /// native-layer claim) and remembers that nothing is applied. Without it a switch
    /// that crosses hosts left the outgoing host drawing beside the incoming one.
    /// `None` when the script has no provider registry or was not drawing `feature`.
    fn release_provider(&self, _feature: &str) -> Option<CommandOutcome> {
        None
    }

    /// Re-read `feature`'s registry (a mod's `SetUp` may have changed it).
    fn refresh_providers(&self, _feature: &str) -> Option<CommandOutcome> {
        None
    }

    /// The WGSL skin the active provider of `feature` supplies.
    ///
    /// The shader lives in the mod, not the app, so the registry is the only channel.
    fn provider_skin(&self, _feature: &str) -> Option<String> {
        None
    }

    /// A workbench's manipulable elements on `object` (fillet and chamfer handles).
    fn manipulator_specs(
        &self,
        _object: &str,
        _element: Option<&str>,
    ) -> Option<Vec<serde_json::Value>> {
        None
    }

    /// The value range the kernel can apply to `element` of `object` for `manipulator`.
    ///
    /// `None` means this half has no opinion (or no kernel): the host keeps the
    /// conservative range it derived from the stage. `Some(Ok(None))` means it looked and
    /// found no bound, which is a different answer.
    fn manipulator_probe(
        &self,
        _object: &str,
        _element: Option<&str>,
        _manipulator: &str,
    ) -> Option<Result<Option<ManipulatorProbe>, String>> {
        None
    }

    /// Accept a dialog the script opened on `token` with the form's `values`.
    fn dialog_accept(&self, _token: &str, _values: &serde_json::Value) -> Option<CommandOutcome> {
        None
    }

    /// Cancel a dialog the script opened on `token`.
    fn dialog_cancel(&self, _token: &str) -> Option<CommandOutcome> {
        None
    }

    /// Whether this host minted the dialog `token` names.
    ///
    /// A [`HostChain`](crate::HostChain) routes an accept/cancel to the member that owns
    /// the token: the primary owns the console, but a subordinate may have opened the
    /// dialog. The default is `false`; a host whose tokens carry a prefix answers from it,
    /// and a chain with no claimant falls back to its primary for compatibility.
    fn owns_dialog(&self, _token: &str) -> bool {
        false
    }

    /// The GPU adapter preference the script's config stores.
    fn gpu_adapter(&self) -> Option<String> {
        None
    }

    /// Persist a GPU adapter preference. `None` when the script does not own it.
    fn set_gpu_adapter(&self, _value: &str) -> Option<GpuPreferenceOutcome> {
        None
    }

    /// Commands this script surface registered at run time.
    ///
    /// The rows this surface's registry would show, catalogue ids included.
    ///
    /// The shell reconciles them with the built-in catalogue: a catalogue id keeps
    /// the catalogue's metadata and takes this row's live `enabled`/`checked` (the
    /// script's `IsActive`/`IsChecked` is the Gui authority), and an id the catalogue
    /// does not list is appended, so a script's verb reaches the palette, the app menu
    /// and the wheel like a built-in. A backend that keeps its own registry (the
    /// Python one) leaves this empty.
    fn commands(&self) -> Vec<CommandInfo> {
        Vec::new()
    }

    /// Run a command this script registered. `None` when the id is not the script's,
    /// so the backend can answer for its own ids first.
    fn run_command(&self, _id: &str) -> Option<CommandOutcome> {
        None
    }

    /// Take over an id the shell would otherwise execute itself.
    ///
    /// [`run_command`](Self::run_command) is the general hook; this is the explicit
    /// opt-in for an id whose *executor* stays the shell (`App_Move`, `App_Undo`, …).
    /// `None` means "run it yourself". The default delegates nothing on purpose: being
    /// registered in the Gui is not a request to execute, or every built-in the app
    /// script registers would route to the interpreter.
    fn claims(&self, _id: &str) -> Option<CommandOutcome> {
        None
    }
}

/// Forwards nothing. The listener a host gets when it supplies none.
pub struct NoopListener;

impl EventListener for NoopListener {
    fn on_event(
        &mut self,
        _event: &ferrocad_inventor::Event,
        _hit: Option<&ferrocad_inventor::Hit>,
        _scene: &mut Scene,
        _directives: &ferrocad_inventor::Directives,
    ) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A script host that stamps its own answers, so forwarding is visible.
    struct Scripted;

    impl ScriptHost for Scripted {
        fn evaluate(&self, code: &str) -> Result<EvalResult, String> {
            Ok(EvalResult {
                ok: true,
                output: format!("ran {code}"),
            })
        }

        fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
            Ok(WorkbenchReport {
                loaded: vec!["Toy/Init.py".to_string()],
                errors: Vec::new(),
            })
        }

        fn tool(&self, name: &str) -> Result<Box<dyn Tool>, String> {
            Err(format!("no tool {name}"))
        }

        fn tool_command(&self, _name: &str, verb: &str) -> bool {
            verb == "cancel"
        }

        fn inventor_scene(&self) -> Result<Scene, String> {
            Err("scripted scene".to_string())
        }

        fn event_listener(&self) -> Box<dyn EventListener> {
            Box::new(NoopListener)
        }
    }

    static SCRIPTED: Scripted = Scripted;

    struct ScriptedBackend;

    impl AppBackend for ScriptedBackend {
        fn script_host(&self) -> Option<&dyn ScriptHost> {
            Some(&SCRIPTED)
        }
    }

    struct PlainBackend;

    impl AppBackend for PlainBackend {}

    /// The document half keeps working without any of this: every scripting method
    /// has a default that forwards, so an implementor writes only what it has.
    #[test]
    fn the_scripting_methods_forward_to_the_script_host() {
        let backend = ScriptedBackend;
        assert_eq!(backend.evaluate("1 + 1").unwrap().output, "ran 1 + 1");
        assert_eq!(
            backend.load_workbenches().unwrap().loaded,
            vec!["Toy/Init.py".to_string()]
        );
        assert!(backend.tool("draft").is_err());
        assert!(backend.tool_command("draft", "cancel"));
        assert!(!backend.tool_command("draft", "finish"));
        assert_eq!(
            backend.inventor_scene().err().as_deref(),
            Some("scripted scene")
        );
        let _listener = backend.event_listener();
        // A half with no data loader loads no pack — the default, not a silent success: it
        // answers an empty report so a host can ask a JS surface too (B19).
        assert!(
            SCRIPTED
                .load_workbench_pack(r#"{"name": "Toy", "version": 1, "files": {}}"#)
                .unwrap()
                .loaded
                .is_empty()
        );
    }

    /// A document-only backend says so rather than pretending to script.
    #[test]
    fn a_backend_without_a_script_host_says_so() {
        let backend = PlainBackend;
        assert!(backend.script_host().is_none());
        assert_eq!(
            backend.evaluate("1").unwrap_err(),
            "scripting is not available in this build"
        );
        assert_eq!(
            backend.tool("draft").err().as_deref(),
            Some("scripted tools are not available in this build")
        );
        assert!(!backend.tool_command("draft", "cancel"));
        assert!(backend.load_workbenches().unwrap().loaded.is_empty());
        assert!(
            backend
                .load_workbench_pack(r#"{"name": "Toy", "version": 1, "files": {}}"#)
                .unwrap()
                .loaded
                .is_empty(),
            "a document-only backend fetches no packs either"
        );
        assert_eq!(backend.inventor_scene().unwrap().root.children.len(), 0);
        let _ = backend.event_listener();
    }
}
