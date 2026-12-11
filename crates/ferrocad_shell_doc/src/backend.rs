//! The engine: a real `ferrocad_core::Document` behind `AppBackend`.
//!
//! The tree, the property rows and the viewport stage are read from one document.
//! Nothing here knows which geometry kernel — if any — is behind it: the parts that
//! need one are the [`DocumentEngine`] the host installs (see the crate docs).

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use ferrocad_core::DocumentHandle;
use ferrocad_core::{
    Document, Matrix4, ObjectId, Placement, Property, Quantity, Rotation, Unit, Vector3,
    status_names,
};
use ferrocad_shell_api::app::{AppBackend, ScriptHost};
use ferrocad_shell_api::catalog::{self, CommandDef, Executor};
use ferrocad_shell_api::commands::{CommandInfo, CommandOutcome};
use ferrocad_shell_api::display::StageMesh;
use ferrocad_shell_api::events::DocumentEvent;
use ferrocad_shell_api::selection::SelectionItem;
use ferrocad_shell_api::settings::{MemorySettings, SettingKind, SettingValue, SettingsBackend};
use ferrocad_shell_api::types::{
    ApplyResult, AxisSummary, Bootstrap, DocumentNode, EvalResult, FailureView, GridProvider,
    GridSummary, ObjectNode, OpenedDocument, PropRow, ProviderFeature, SetResult,
    VisibilityOutcome, WorkbenchReport,
};
use ferrocad_shell_api::view::{GizmoRequest, ViewRequest, ViewState as ShellViewState};
use ferrocad_stage::{InteractionCommit, TRANSFORM_ID};

use crate::appearance_settings;
use crate::grid_settings;
use crate::theme_settings;
use crate::{DocumentEngine, NoEngine};

/// The commands the Rust half answers, whose ids the catalogue names once.
///
/// The four verbs are catalogue entries now (both halves offer them); `SNAP` is
/// Draft's command, so the catalogue owns only the id that both halves toggle.
const SNAP: &str = catalog::SNAP_LOCK;
const FIT: &str = catalog::FIT;
const VISIBILITY: &str = catalog::TOGGLE_VISIBILITY;
const UNDO: &str = catalog::UNDO;
const REDO: &str = catalog::REDO;

/// The prefix of the dialog tokens this backend mints for `App_Move`.
///
/// The shell's Move form is the typed twin of the gizmo: `App_Move` returns a token
/// and `dialog_accept` applies the delta. The Python backend hands the token to an
/// interpreter; here it is only a marker, so any token carrying this prefix is ours.
const MOVE_TOKEN: &str = "rust-move";

/// The document property a hide adds on first use. The Python backend writes the same
/// switch, and keeping it on the document is what makes a hide undoable.
const VISIBILITY_PROPERTY: &str = "Visibility";

/// The Part workbench's edge dress-up manipulator.
///
/// A literal, not a dependency: the id is part of the manipulator contract, and this is
/// the document half — it must not link a presentation crate (`ferrocad_part_gui` owns
/// the constant and the arc that emits it).
const DRESS_UP: &str = "dress_up";

/// The Part workbench's face push/pull stem (same contract as [`DRESS_UP`]).
const PUSH_PULL: &str = "push_pull";

/// The one startup document's name (the window title and the status line use it).
///
/// The engine supplies the contents — the Part-backed one is the same checked-in
/// archive `python/ferrocad_shell.bootstrap` opens on the desktop, embedded so a
/// host with no `python/` tree on disk (the browser) still boots the identical
/// document name, object tree and shape.
const DOCUMENT: &str = "Sample";

/// The prefix of a script-owned settings node (`Settings/Axis`, `Settings/Grid`).
const SETTINGS_NODE: &str = "Settings/";

/// The settings group a composition keeps its provider choice in.
///
/// This is the key the Python facade already reads and writes for the backends its own
/// interpreter registers — `FreeCAD.ParamGet("User parameter:BaseApp/Preferences/Mods")`
/// `.GetGroup("Providers").GetString(feature, "")` — so one store answers for both
/// halves, including a backend only the page lists, which the facade itself can never
/// name (its `_selected` falls back to priority for a value it does not register).
const PROVIDER_GROUP: &str = "Mods/Providers";

/// The opaque steel grey the desktop Part workbench gives document solids.
const DEFAULT_COLOR: [f32; 4] = [0.30, 0.34, 0.40, 1.0];

/// Where the backend's document lives.
///
/// The same backend serves two kinds of host. A host that stands alone (the browser,
/// the tests, an `--open` desktop) owns its document outright. A desktop build that
/// also embeds CPython must share one with `ferrocad_py`: `FreeCAD.ActiveDocument`
/// and the model tree have to be the *same* document, not two copies that drift.
///
/// The shared variant holds no handle. A script can open or close documents at run
/// time, so the active one is looked up per access rather than captured at boot.
enum DocSource {
    /// A document this backend owns: the sample, a file it opened, or a test's.
    Isolated {
        name: String,
        document: DocumentHandle,
    },
    /// The process-wide registry in `ferrocad_core::application`, which
    /// `ferrocad_py` binds `FreeCAD.ActiveDocument` to.
    SharedRegistry,
}

/// The mutable half of the backend: where the document lives, and the state the view
/// commands toggle.
struct State {
    source: DocSource,
    view: ShellViewState,
    /// The host's user-settings store. The native appearance groups (grid, axis
    /// cross, gizmo) hydrate the presentation state from here, and `set_view_state`
    /// writes every applied change back, so a native parameter store and a browser
    /// store share one schema.
    settings: Box<dyn SettingsBackend>,
    snap: bool,
    /// The shell's selection, mirrored for `App_Move`: the typed move applies to the
    /// selection, not to a named target.
    selection: Vec<String>,
    /// How many Move dialogs this backend has minted, so two open forms cannot spend
    /// each other's token.
    move_dialogs: u64,
    /// The claim the loaded provider last stated (`axis.overlay`, `grid_overlay`).
    ///
    /// Kept apart from [`view`](Self::view) because the boot request is rebuilt from the
    /// store, not from the mirror: without this a restored provider's claim never
    /// reached the first frame, and the native triad drew beside the overlay that
    /// replaced it.
    provider_claim: ViewRequest,
}

/// What one edit did, kept after the document borrow is released.
///
/// Built inside the document closure (where the object ids are known) and announced
/// by [`DocumentBackend::announce`] once the lock is gone, so a script callback cannot
/// re-enter a held document.
struct EditReport {
    /// The transaction name (`Set property`, `Move`, …).
    transaction: String,
    /// The objects the edit wrote.
    touched: Vec<String>,
    /// The objects `recompute()` executed; `None` when the path did not recompute.
    executed: Option<Vec<String>>,
}

impl EditReport {
    fn new(transaction: &str, touched: Vec<String>, executed: Option<Vec<String>>) -> Self {
        Self {
            transaction: transaction.to_string(),
            touched,
            executed,
        }
    }
}

/// The document half's `AppBackend`: a real document, no interpreter.
///
/// A host installs one of these on the shell (the browser host does, and so does a
/// desktop edition) instead of an interpreter-backed backend. Everything it does is
/// kernel-free; [`engine`](Self::engine) is the only part that is not.
pub struct DocumentBackend {
    state: RefCell<State>,
    /// Why the sample document could not be built, if it could not.
    boot_error: Option<String>,
    /// The scripting half, when the host augments this document with one (the JS
    /// surface, S7). The document half never needs it.
    script: Option<Box<dyn ferrocad_shell_api::app::ScriptHost>>,
    /// The geometry half: object-type registration, the sample, meshing and the
    /// Part feature edits a manipulator commit asks for. [`NoEngine`] in a build
    /// that links no kernel.
    engine: Box<dyn DocumentEngine>,
}

impl DocumentBackend {
    /// The kernel-free backend: a real document and an empty sample.
    ///
    /// A build with this backend opens and saves `.FCStd` files, keeps an undo
    /// history and answers the whole `AppBackend` surface; it draws no stored shape,
    /// because meshing one needs a kernel. A script half still supplies its own
    /// meshes, which is how a kernel-free edition (the toy) draws anything at all.
    pub fn new() -> Self {
        Self::with_engine(NoEngine)
    }

    /// Compose `engine` and build its sample document.
    ///
    /// In a wasm build this must run after the module's static constructors
    /// (`__wasm_call_ctors`): a kernel's C++ runtime has to be initialised before
    /// the first call. A kernel-free engine has no such constraint.
    pub fn with_engine(engine: impl DocumentEngine) -> Self {
        let engine: Box<dyn DocumentEngine> = Box::new(engine);
        let (document, boot_error) = engine.sample();
        Self::isolated(DOCUMENT, document, boot_error, engine)
    }

    /// Boot against the process-wide registry `ferrocad_py` binds to, kernel-free.
    pub fn from_shared_registry() -> Self {
        Self::from_shared_registry_with(NoEngine)
    }

    /// Boot against the process-wide registry `ferrocad_py` binds to, with `engine`.
    ///
    /// Nothing is built here. [`bootstrap`](AppBackend::bootstrap) adopts whatever the
    /// registry holds — the document an interpreter created, or the sample when the
    /// registry is still empty — so composing this with a script half can never put a
    /// second document in front of the one that half is about to make.
    ///
    /// Nothing is captured either: every access reads the registry's active document,
    /// so a script that opens or closes one is visible on the next call.
    pub fn from_shared_registry_with(engine: impl DocumentEngine) -> Self {
        Self {
            state: RefCell::new(State {
                source: DocSource::SharedRegistry,
                view: ShellViewState::default(),
                settings: Box::new(MemorySettings::default()),
                snap: false,
                selection: Vec::new(),
                move_dialogs: 0,
                provider_claim: ViewRequest::default(),
            }),
            boot_error: None,
            script: None,
            engine: Box::new(engine),
        }
    }

    /// The geometry half this backend was composed with.
    pub fn engine(&self) -> &dyn DocumentEngine {
        self.engine.as_ref()
    }

    /// A backend that owns `document` under `name`.
    fn isolated(
        name: &str,
        document: Document,
        boot_error: Option<String>,
        engine: Box<dyn DocumentEngine>,
    ) -> Self {
        Self {
            state: RefCell::new(State {
                source: DocSource::Isolated {
                    name: name.to_string(),
                    document: Arc::new(Mutex::new(document)),
                },
                view: ShellViewState::default(),
                settings: Box::new(MemorySettings::default()),
                snap: false,
                selection: Vec::new(),
                move_dialogs: 0,
                provider_claim: ViewRequest::default(),
            }),
            boot_error,
            script: None,
            engine,
        }
    }

    /// Replace the host's settings store and hydrate the appearance from it.
    ///
    /// The shell asks the backend for its presentation state at boot, so the stored
    /// values have to be in `State.view` before that read. Values the store does not
    /// hold keep the built-in defaults; an invalid stored value is ignored by
    /// `ViewState::apply` without discarding the rest. All three native groups (grid,
    /// axis cross, gizmo) come from the same store, so a browser file and a desktop
    /// parameter file describe one appearance policy.
    pub fn with_settings_backend(self, settings: Box<dyn SettingsBackend>) -> Self {
        {
            let mut state = self.state.borrow_mut();
            state.view = appearance_settings::load(settings.as_ref(), &state.view);
            state.settings = settings;
        }
        self.hydrate_script();
        self
    }

    /// Add a scripting surface to this document backend.
    ///
    /// The JS host (S7) is the first user: the document stays `DocumentBackend`, and
    /// the script half is a [`ScriptHost`](ferrocad_shell_api::app::ScriptHost) that
    /// calls into the page. The shell finds it through `script_host()`, so
    /// `evaluate`, the event listener and the script's commands all work unchanged.
    pub fn with_script_host(
        mut self,
        script: Box<dyn ferrocad_shell_api::app::ScriptHost>,
    ) -> Self {
        self.script = Some(script);
        self.hydrate_script();
        self
    }

    /// Push the host's store into the script half, then re-apply its provider choices.
    ///
    /// Called from whichever of [`with_settings_backend`](Self::with_settings_backend)
    /// and [`with_script_host`](Self::with_script_host) completes the pair, because a
    /// composition builds them in either order (the desktop installs the store first,
    /// the browser the script first), and again from
    /// [`bootstrap`](AppBackend::bootstrap) once the script half is up.
    ///
    /// The boot call is the authoritative one on the desktop, where the store *is* the
    /// interpreter's parameter file: `python/` only joins `sys.path` inside the script
    /// half's own boot, so a read taken at composition time cannot see `FreeCAD` yet. It
    /// is idempotent — a choice already applied is not re-applied — so the early pass
    /// only ever saves the boot one work.
    ///
    /// The restore is the read half of what [`set_property`](AppBackend::set_property) and
    /// [`set_provider`](AppBackend::set_provider) write: either switch records the chosen
    /// backend in `Mods/Providers`, the same key `FerroCADGui` keeps its own choice in, so
    /// the composition — not one half — owns the selection. That is what lets a backend
    /// only the page lists (the JS axis cross) come back after a restart instead of the
    /// native one it displaced: the switch runs through the host's own `set_provider`, so
    /// the losing half is released exactly as a click on the selector row would release
    /// it.
    fn hydrate_script(&self) {
        let Some(script) = self.script.as_deref() else {
            return;
        };
        // The store's values reach the script half first: a provider that reads its own
        // settings while activating has to see them.
        {
            let state = self.state.borrow();
            seed_script_settings(script, state.settings.as_ref());
        }
        // Read the choices before switching anything, so no borrow of `state` is held
        // across a callback that may write through it.
        let chosen: Vec<(String, String)> = {
            let state = self.state.borrow();
            script
                .provider_features()
                .into_iter()
                .filter_map(|feature| {
                    let stored = stored_provider(state.settings.as_ref(), &feature.feature)?;
                    // A backend this build no longer lists is the host's own business:
                    // its registry keeps the default, and the stale entry stays until
                    // the next switch overwrites it.
                    if !feature
                        .providers
                        .iter()
                        .any(|provider| provider.backend == stored)
                    {
                        return None;
                    }
                    let active = feature.providers.iter().find(|provider| provider.active);
                    (active.map(|provider| provider.backend.as_str()) != Some(stored.as_str()))
                        .then(|| (feature.feature, stored))
                })
                .collect()
        };
        for (feature, backend) in chosen {
            let Some(outcome) = script.set_provider(&feature, &backend) else {
                continue;
            };
            // The switch's own claim (hiding the native triad, say) is the presentation
            // state the shell reads at boot, so it has to be applied here: no command
            // runs before the first frame to hand it over.
            if let Some(view) = outcome.view {
                let mut state = self.state.borrow_mut();
                let _ = state.view.apply(&view);
                absorb_claim(&mut state.provider_claim, &view);
            }
        }
    }

    /// Record the backend `Settings/<Feature>`'s selector just chose.
    ///
    /// The value comes back from the registry, not from the row: the form shows a
    /// label, and the store keeps the id every host resolves. The key is the feature id
    /// the registry uses (`axis`, not the node's `Axis`), which is also the one the
    /// Python facade reads.
    fn remember_provider(&self, object: &str, view: Option<&ViewRequest>) {
        let Some(node) = object.strip_prefix(SETTINGS_NODE) else {
            return;
        };
        let Some(script) = self.script.as_deref() else {
            return;
        };
        let Some(feature) = script
            .provider_features()
            .into_iter()
            .find(|entry| entry.feature.eq_ignore_ascii_case(node))
        else {
            return;
        };
        let Some(backend) = feature
            .providers
            .iter()
            .find(|provider| provider.active)
            .map(|provider| provider.backend.clone())
        else {
            return;
        };
        self.record_switch(&feature.feature, &backend, view);
    }

    /// Keep a switch the composition performed: the stored choice and its claim.
    ///
    /// Both entry points land here — `Settings/<Feature>`'s provider row and the
    /// `set_provider` verb the popover and Dev Tools run — so one of them can never
    /// remember a switch the other forgets.
    fn record_switch(&self, feature: &str, backend: &str, view: Option<&ViewRequest>) {
        let mut state = self.state.borrow_mut();
        if let Err(error) = state.settings.set(
            PROVIDER_GROUP,
            feature,
            SettingValue::String(backend.to_string()),
        ) {
            // A store that refuses is worth saying out loud: the switch worked, so the
            // only symptom is the choice being gone after the next restart.
            log::warn!(
                "ferrocad: the {feature} provider choice ({backend}) was not stored: {error}"
            );
        }
        if let Some(view) = view {
            absorb_claim(&mut state.provider_claim, view);
        }
    }

    /// Run one document edit and announce it, once, when it commits.
    ///
    /// `run` returns the edit's outcome and a report — or `None` for a refusal,
    /// which stays silent. The announcement happens after `with_document_mut` has
    /// released the document, so a script callback never runs against a held lock.
    fn edit<R>(
        &self,
        run: impl FnOnce(&str, &mut Document) -> Result<(R, Option<EditReport>), String>,
    ) -> Result<R, String> {
        let (result, report) = self.with_document_mut(run)?;
        if let Some(report) = &report {
            self.announce(report);
        }
        Ok(result)
    }

    /// Announce one committed edit to the script half.
    ///
    /// `document.edited` first (the transaction and what it wrote), then
    /// `document.recomputed` when the path recomputed. A path that wrote but did not
    /// recompute (a rename, a visibility toggle) emits only the edit.
    fn announce(&self, report: &EditReport) {
        let Some(script) = self.script.as_deref() else {
            return;
        };
        script.on_document_event(&DocumentEvent::edited(&report.transaction, &report.touched));
        if let Some(executed) = &report.executed {
            script.on_document_event(&DocumentEvent::recomputed(executed));
        }
    }

    /// Announce one event that is not a document edit: a selection change or a
    /// transform session boundary. Same channel, same fixed vocabulary.
    fn announce_event(&self, event: &DocumentEvent) {
        if let Some(script) = self.script.as_deref() {
            script.on_document_event(event);
        }
    }

    /// The edge dress-up commit: a `Part::Fillet`/`Part::Chamfer` over the body.
    ///
    /// The feature is named `<object>_<mode>` and reused by the next scrub, so one drag
    /// does not leave a feature per frame — the same rule the edition's Python provider
    /// follows, which is what keeps the two paths interchangeable.
    fn dress_up(
        &mut self,
        commit: &InteractionCommit,
        object: &str,
        fillet: bool,
    ) -> Result<ApplyResult, String> {
        let Some(edge) = commit.element.as_deref().filter(|edge| !edge.is_empty()) else {
            return Ok(apply_refused("a dress-up needs an edge"));
        };
        let first = commit.values.first().copied().unwrap_or(1.0);
        let second = commit.values.get(1).copied().unwrap_or(0.0);
        if !(first > 0.0) {
            return Ok(apply_refused("the dress-up size must be positive"));
        }
        let mode = if fillet { "Fillet" } else { "Chamfer" };
        let feature = format!("{object}_{mode}");
        let transaction = format!("{mode} {object}");
        let edge = edge.to_string();
        let captured: std::cell::RefCell<Option<FailureView>> = std::cell::RefCell::new(None);
        let result = self.edit(|_, document| {
            if document.get_by_name(object).is_none() {
                return Ok((apply_refused(format!("no object {object}")), None));
            }
            let executed = match in_transaction(document, &transaction, |document| {
                match self
                    .engine
                    .dress_up(document, object, &feature, &edge, first, second, fillet)
                {
                    Ok(executed) => Ok(executed),
                    Err(error) => {
                        // `in_transaction` rolls the feature back below, so read the
                        // typed failure while it still exists.
                        if let Some(id) = document.get_by_name(&feature)
                            && let Some(object) = document.object(id)
                            && let Some(failure) = &object.failure
                        {
                            *captured.borrow_mut() =
                                Some(FailureView::from_operation_failure(&object.name, failure));
                        }
                        Err(error)
                    }
                }
            }) {
                Ok(executed) => executed,
                Err(error) => return Ok((apply_refused(error), None)),
            };
            Ok((
                ApplyResult {
                    ok: true,
                    ..Default::default()
                },
                Some(EditReport::new(
                    &transaction,
                    vec![object.to_string(), feature.clone()],
                    Some(object_names(document, &executed)),
                )),
            ))
        });
        let mut result = result?;
        if !result.ok
            && let Some(failure) = captured.into_inner()
        {
            result.failure = Some(failure);
        }
        Ok(result)
    }

    /// The face push/pull commit: extrude the named face and fuse or cut it into the
    /// body.
    ///
    /// The sign of the distance decides the transaction's name, and the engine builds
    /// the extrusion and the boolean: outward is a fuse, inward a cut. The extrusion is
    /// hidden and the boolean consumes its `Base`, so the body is replaced rather than
    /// drawn beside its own result.
    fn push_pull(
        &mut self,
        commit: &InteractionCommit,
        object: &str,
    ) -> Result<ApplyResult, String> {
        let Some(face) = commit.element.as_deref().filter(|face| !face.is_empty()) else {
            return Ok(apply_refused("push/pull needs a face element"));
        };
        let distance = commit.values.first().copied().unwrap_or(0.0);
        if distance.abs() < 1e-9 {
            return Ok(ApplyResult {
                ok: true,
                ..Default::default()
            });
        }
        let outward = distance > 0.0;
        let face = face.to_string();
        let transaction = format!("{} {object}", if outward { "Extrude" } else { "Pocket" });
        let extrusion_name = format!("{object}_Extrusion");
        let feature_name = format!("{object}_{}", if outward { "Fuse" } else { "Cut" });
        self.edit(|_, document| {
            if document.get_by_name(object).is_none() {
                return Ok((apply_refused(format!("no object {object}")), None));
            }
            let executed = match in_transaction(document, &transaction, |document| {
                self.engine.push_pull(
                    document,
                    object,
                    &extrusion_name,
                    &feature_name,
                    &face,
                    distance,
                )
            }) {
                Ok(executed) => executed,
                Err(error) => return Ok((apply_refused(error), None)),
            };
            Ok((
                ApplyResult {
                    ok: true,
                    ..Default::default()
                },
                Some(EditReport::new(
                    &transaction,
                    vec![
                        object.to_string(),
                        extrusion_name.clone(),
                        feature_name.clone(),
                    ],
                    Some(object_names(document, &executed)),
                )),
            ))
        })
    }

    /// The active document's name and shared handle.
    ///
    /// The registry lock is released before this returns. Nothing may hold it while a
    /// document is locked: a script callback that walks from the document back to the
    /// registry would deadlock against the other order.
    fn active_document(&self) -> Option<(String, DocumentHandle)> {
        let isolated = {
            let state = self.state.borrow();
            match &state.source {
                DocSource::Isolated { name, document } => {
                    Some((name.clone(), Arc::clone(document)))
                }
                DocSource::SharedRegistry => None,
            }
        };
        if isolated.is_some() {
            return isolated;
        }
        let registry = registry();
        let name = registry.active()?.to_string();
        let handle = registry.get(&name)?;
        drop(registry);
        Some((name, handle))
    }

    /// Run `read` with the active document and its name.
    ///
    /// `None` when a shared registry has no active document — every document was
    /// closed — which the read paths report as "nothing to show", not as an error.
    fn with_document<R>(&self, read: impl FnOnce(&str, &Document) -> R) -> Option<R> {
        let (name, handle) = self.active_document()?;
        let document = lock(&handle);
        Some(read(&name, &document))
    }

    /// Run `edit` with the active document, locked for writing.
    ///
    /// The edit happens inside the registry's own handle, so a document the Python
    /// wrappers already hold is the one that changes — including its undo history,
    /// which belongs to the document rather than to a copy of it.
    fn with_document_mut<R>(
        &self,
        edit: impl FnOnce(&str, &mut Document) -> Result<R, String>,
    ) -> Result<R, String> {
        let Some((name, handle)) = self.active_document() else {
            return Err("no active document".to_string());
        };
        let mut document = lock(&handle);
        edit(&name, &mut document)
    }

    /// Make `document` the active one, returning the name it is known by.
    ///
    /// In the registry an already-open name keeps its handle and the contents are
    /// replaced inside it, so a `PyDocument` wrapper survives a re-open; a new name is
    /// registered and activated, which is what makes `FreeCAD.ActiveDocument` the file
    /// that was just opened. An isolated backend swaps its own document.
    fn install_document(&mut self, proposed: &str, document: Document) -> String {
        if matches!(&self.state.borrow().source, DocSource::SharedRegistry) {
            let mut registry = registry();
            if let Some(handle) = registry.get(proposed) {
                registry.set_active(proposed);
                // The document lock is taken only after the registry's is gone.
                drop(registry);
                *lock(&handle) = document;
                return proposed.to_string();
            }
            let (name, _) = registry.insert_document(proposed, document);
            return name;
        }
        let mut state = self.state.borrow_mut();
        let DocSource::Isolated {
            name,
            document: handle,
        } = &mut state.source
        else {
            unreachable!("the shared case returned above")
        };
        *lock(handle) = document;
        *name = proposed.to_string();
        proposed.to_string()
    }

    /// Open the canonical sample in the shared registry when nothing is open.
    ///
    /// The browser's RustPython half *seeds* an already-open document and cannot create
    /// one (`FreeCAD.newDocument` is refused); it also captures `FreeCAD.ActiveDocument`
    /// into its console namespace when the interpreter boots. The browser therefore
    /// opens the sample *before* booting the interpreter, and an edition's `seed_sample`
    /// adds its own objects to it. A registry that already has an active document (or an
    /// isolated backend, which installs its sample in the constructor) is left alone.
    pub fn open_starting_sample(&mut self) -> Result<(), String> {
        if self.active_document().is_some() {
            return Ok(());
        }
        let (document, boot_error) = self.engine.sample();
        self.install_document(DOCUMENT, document);
        match boot_error {
            Some(error) => {
                self.boot_error = Some(error.clone());
                Err(error)
            }
            None => Ok(()),
        }
    }
}

impl Default for DocumentBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AppBackend for DocumentBackend {
    fn bootstrap(&mut self) -> Result<Bootstrap, String> {
        if let Some(error) = self.boot_error.clone() {
            return Err(error);
        }
        // The script half boots the engine when it has one: it starts the interpreter
        // and creates (or adopts) the document in the registry. It runs here, not in
        // the constructor, because `backend::install` composes the backend before
        // `Shell::boot_with` calls this.
        let booted = match self.script.as_deref() {
            Some(host) => host.bootstrap()?,
            None => None,
        };
        // Now the script half is *up*: its interpreter booted and its mods registered
        // their providers. The stored provider choice is re-applied here rather than at
        // composition time, because on the desktop the store *is* the interpreter's
        // parameter file — `python/` only joins `sys.path` in the boot above, so an
        // earlier read cannot see `FreeCAD` at all and the restore silently did nothing.
        self.hydrate_script();
        if let Some(boot) = booted {
            self.boot_error = None;
            return Ok(boot);
        }
        // No script half (or one that returned `None`), and nothing open: build the
        // sample now. This is deliberately after the script half's chance to boot, so a
        // host that makes its own document never leaves the sample behind it.
        self.open_starting_sample()?;
        Ok(Bootstrap {
            version: env!("CARGO_PKG_VERSION").to_string(),
            backend: "rust".to_string(),
            document: self
                .active_document()
                .map(|(name, _)| name)
                .unwrap_or_else(|| DOCUMENT.to_string()),
        })
    }

    fn hello(&self) -> Result<String, String> {
        // An installed interpreter names itself, and its line is the honest one for
        // this build: the document half has no interpreter of its own.
        if let Some(line) = self
            .script
            .as_deref()
            .and_then(|host| host.hello().ok())
            .flatten()
        {
            return Ok(line);
        }
        Ok(format!(
            "FerroCAD shell · Rust document backend · {} · no CPython",
            self.engine.kernel()
        ))
    }

    /// Replace the sample with a decoded `.FCStd` file.
    ///
    /// The host owns the picker, so this is the only place a document arrives from
    /// outside the build. The saved shapes are recomputed so a file from another build
    /// cannot rely on geometry it did not rebuild here.
    fn open_document(&mut self, name: &str, bytes: &[u8]) -> Result<OpenedDocument, String> {
        let document = decode_document(self.engine.as_ref(), bytes)?;
        let objects = document.object_ids().len();
        // The registry path registers and activates it, so `FreeCAD.ActiveDocument` is
        // the file the shell just opened rather than a second copy of it.
        let name = self.install_document(name, document);
        {
            let mut state = self.state.borrow_mut();
            state.selection.clear();
            state.move_dialogs = 0;
        }
        Ok(OpenedDocument {
            document: name,
            objects,
        })
    }

    fn save_document(&self) -> Result<Vec<u8>, String> {
        let Some(saved) = self.with_document(|name, document| document.to_saved(name)) else {
            return Err("no active document".to_string());
        };
        ferrocad_core::fcstd_write::encode_fcstd(&saved).map_err(|error| error.to_string())
    }

    fn model_tree(&self) -> Result<Vec<DocumentNode>, String> {
        // The registry is the source (D4): every open document, in name order, with the
        // active one marked. The registry lock is released before any document is
        // locked, for the same reason `active_document` releases it first.
        let isolated = {
            let state = self.state.borrow();
            match &state.source {
                DocSource::Isolated { name, document } => {
                    Some((name.clone(), Arc::clone(document)))
                }
                DocSource::SharedRegistry => None,
            }
        };
        let mut tree: Vec<DocumentNode> = Vec::new();
        match isolated {
            Some((name, handle)) => tree.push(document_node(&name, &handle, true)),
            None => {
                let (documents, active) = {
                    let registry = registry();
                    (registry.documents(), registry.active().map(str::to_string))
                };
                for (name, handle) in documents {
                    let active = active.as_deref() == Some(name.as_str());
                    tree.push(document_node(&name, &handle, active));
                }
            }
        }
        // A script surface appends what it owns after the document's own nodes (the
        // synthetic `Settings/<Feature>` roots). No document lock is held here: the
        // script's walk is its own code and must not see one.
        //
        // The grid's node is the document half's when the script did not list it: the
        // namespace is per feature, so a script that lists only the axis leaves the
        // grid card to this half (see `grid_settings::merge`). That is what gives
        // `?runtime=plain` and `?runtime=js` the card at all, and it keeps a desktop
        // running `--addons mods/AxisOverlay` as complete as the browser.
        let mut settings_nodes = Vec::new();
        if let Some(script) = &self.script {
            settings_nodes = script.extra_tree_nodes();
        }
        grid_settings::merge(&mut settings_nodes);
        // The token table rides with the settings: it is read-only, but it is the answer
        // to "which ink is that?" beside the rows that own the inks.
        theme_settings::merge(&mut settings_nodes);
        tree.extend(settings_nodes);
        Ok(tree)
    }

    /// Make one open document active.
    ///
    /// The Gui app owns the lifecycle, so a script half answers first: activation
    /// fires its document listeners (the outgoing document's `deactivated`, the
    /// incoming one's `activated`), which is what makes a provider detach and attach
    /// its per-document effects. Without one, the registry's active marker is the
    /// whole answer.
    fn activate_document(&mut self, name: &str) -> Result<(), String> {
        if let Some(result) = self
            .script_host()
            .and_then(|host| host.activate_document(name))
        {
            result?;
        } else {
            let isolated = {
                let state = self.state.borrow();
                match &state.source {
                    DocSource::Isolated { name: own, .. } => Some(own.clone()),
                    DocSource::SharedRegistry => None,
                }
            };
            match isolated {
                Some(own) if own == name => {}
                Some(own) => return Err(format!("no document {name} (this backend owns {own})")),
                None => {
                    if !registry().set_active(name) {
                        return Err(format!("no document {name}"));
                    }
                }
            }
        }
        // The selection named an object in the document that just went inactive.
        self.state.borrow_mut().selection.clear();
        Ok(())
    }

    fn properties(&self, object: &str) -> Result<Vec<PropRow>, String> {
        // A script-owned node first. `Settings/Grid` is not in the document, so the
        // lookup below would answer "no rows" for a node the tree just showed.
        if let Some(rows) = self
            .script
            .as_deref()
            .and_then(|host| host.extra_properties(object))
        {
            return Ok(rows);
        }
        // Then this half's own synthetic nodes (the grid card), which exist precisely
        // when no script claimed the namespace. The theme card answers **before** the
        // grid card because `grid_settings::rows` claims the whole `Settings/`
        // namespace (it returns the empty list for a node it does not implement).
        if let Some(rows) = theme_settings::rows(object) {
            return Ok(rows);
        }
        let view = self.state.borrow().view.clone();
        if let Some(rows) = grid_settings::rows(object, &view) {
            return Ok(rows);
        }
        Ok(self
            .with_document(|_, document| {
                let Some(id) = document.get_by_name(object) else {
                    return Vec::new();
                };
                let Some(object) = document.object(id) else {
                    return Vec::new();
                };
                property_rows(object)
            })
            .unwrap_or_default())
    }

    fn object_failure(&self, object: &str) -> Option<FailureView> {
        self.with_document(|_, document| {
            let id = document.get_by_name(object)?;
            let object = document.object(id)?;
            object
                .failure
                .as_ref()
                .map(|failure| FailureView::from_operation_failure(&object.name, failure))
        })
        .flatten()
    }

    fn stage_meshes(&self) -> Result<Vec<StageMesh>, String> {
        // The document builds every object it can. Its own tessellation is a memo hit
        // — 35 ms on the 900a assembly — where the interpreter's copy of the same rows
        // costs ~1.3 s, because the arrays cross the boundary twice (into Python
        // `bytes`, then back into Rust).
        let meshes = self.with_document(|_, document| {
            let mut meshes = Vec::new();
            // The engine decides what is drawn: a feature replaces the object it
            // consumes (the box under a fillet), and a hidden object is skipped. The
            // native host asks the same function, so the two cannot disagree.
            for id in ferrocad_core::drawable(document) {
                let Some(object) = document.object(id) else {
                    continue;
                };
                let Some(meshed) = self.engine.mesh(object) else {
                    continue;
                };
                // The engine memoises: a sync of an unchanged document copies, it does
                // not re-mesh (a kernel meshes per face either way). It hands back the
                // frame the mesh was built in plus the move that places it — the rows
                // stay identical across a move, so the viewport patches packet
                // transforms instead of re-emitting 1.24 M vertices. The memo's `Arc` is
                // what crosses the seam: the sync does not copy the mesh, and the
                // synchroniser recognises an unchanged object by pointer.
                let (mesh, placement) =
                    meshed.map_err(|error| format!("{}: {error}", object.name))?;
                meshes.push(StageMesh {
                    // A stable per-document pick id; `DisplaySync` maps it to the name.
                    entity: id as u32 + 1,
                    object: object.name.clone(),
                    label: object.label.clone(),
                    mesh,
                    origin: placement_base(object),
                    placement: Some(placement),
                    color: Some(object_color(object)),
                    display: Some(display_key(object).to_string()),
                });
            }
            Ok::<_, String>(meshes)
        });
        let mut meshes = match meshes {
            Some(meshes) => meshes?,
            // No active document: nothing is drawn, which is not a failure.
            None => Vec::new(),
        };
        // Now ask the script half, for the objects the document cannot mesh — one with
        // no `Shape` (the toy edition's procedural meshes) — and for any object a mod
        // deliberately draws itself. It is told which ones are already built, so it
        // does not re-tessellate a shape the document has: on the 900a assembly that
        // would copy 50 MB through the interpreter on every sync.
        let have: Vec<&str> = meshes.iter().map(|mesh| mesh.object.as_str()).collect();
        if let Some(extra) = self
            .script
            .as_deref()
            .and_then(|host| host.stage_meshes(&have))
        {
            for mesh in extra? {
                match meshes
                    .iter_mut()
                    .find(|existing| existing.object == mesh.object)
                {
                    // A script that answers for an object the document meshed is
                    // overriding it on purpose.
                    Some(slot) => *slot = mesh,
                    None => meshes.push(mesh),
                }
            }
        }
        // A diagnostics line, not the per-shape tessellation counts `log_shapes`
        // prints: this is the set the stage actually draws, so the smoke check can
        // prove that a feature is not drawn beside the object it consumed.
        log::info!(
            "ferrocad: stage draws {}",
            meshes
                .iter()
                .map(|mesh| mesh.object.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ok(meshes)
    }

    /// Commands this document offers.
    ///
    /// The catalogue is the source of every built-in's metadata; this backend fills in
    /// the live state. A host that installed a scripting surface appends the commands
    /// it registered, so a script's verb reaches the palette like a built-in.
    fn commands(&self) -> Result<Vec<CommandInfo>, String> {
        let (view, snap, selection) = {
            let state = self.state.borrow();
            (state.view.clone(), state.snap, state.selection.clone())
        };
        // A document is not needed to list the commands: with none open (a shared
        // registry whose documents were all closed) the edit verbs are simply disabled.
        let (has_undo, has_redo) = self
            .with_document(|_, document| (document.has_undo(), document.has_redo()))
            .unwrap_or((false, false));
        let mut commands: Vec<CommandInfo> =
            catalog::builtin().iter().map(CommandDef::info).collect();
        // A verb is enabled only while it can act: history for undo/redo, a selection
        // for hide/show. The metadata (label, accelerator, surface) is the catalogue's.
        for command in &mut commands {
            match command.id.as_str() {
                catalog::TOGGLE_GRID => command.checked = view.grid,
                catalog::TOGGLE_AXIS_CROSS => command.checked = view.axis_cross,
                catalog::TOGGLE_GIZMO => command.checked = view.gizmo.enabled,
                catalog::UNDO => command.enabled = has_undo,
                catalog::REDO => command.enabled = has_redo,
                catalog::TOGGLE_VISIBILITY => command.enabled = !selection.is_empty(),
                _ => {}
            }
        }

        // The scripting half's rows, fetched once: the merge below reads them twice.
        let scripted = self.script.as_ref().map(|script| script.commands());

        // Snap is Draft's command, not a shell built-in. When the script lists it,
        // Draft's row is the one to show — its label, its menu and its `IsChecked`
        // are the Gui app's answers. This local switch is only the `runtime=plain`
        // fallback, with no engine-side effect yet.
        if !scripted
            .as_ref()
            .is_some_and(|rows| rows.iter().any(|command| command.id == SNAP))
        {
            let mut snap_row = row(SNAP, "Snap", "snap");
            snap_row.checkable = true;
            snap_row.checked = snap;
            commands.push(snap_row);
        }

        // A scripting surface contributes the Gui app's live state: a catalogue id
        // keeps the catalogue's metadata and takes the script's `enabled`/`checked`
        // (`IsActive`/`IsChecked`), so the palette greys exactly what the interpreter
        // would. An id the catalogue does not list is appended.
        if let Some(scripted) = &scripted {
            for command in &mut commands {
                if catalog::find(&command.id).is_none() {
                    continue;
                }
                if let Some(scripted) = scripted.iter().find(|row| row.id == command.id) {
                    command.enabled = scripted.enabled;
                    command.checked = scripted.checked;
                }
            }
            for command in scripted {
                if !commands.iter().any(|existing| existing.id == command.id) {
                    commands.push(command.clone());
                }
            }
        }
        Ok(commands)
    }

    /// The scripting half, when the host installed one with `with_script_host`.
    fn script_host(&self) -> Option<&dyn ferrocad_shell_api::app::ScriptHost> {
        self.script.as_deref()
    }

    /// A pack the host fetched runs in the script half (B19).
    ///
    /// `load_workbenches` cannot reach here: it needs a filesystem, and the browser — the
    /// half that fetches packs — has none. The document half owns no interpreter, so with
    /// no script installed there is nothing to run a pack with; the empty report is the
    /// same answer a host gets when it fetched nothing.
    fn load_workbench_pack(&self, pack: &str) -> Result<WorkbenchReport, String> {
        match self.script.as_deref() {
            Some(script) => script.load_workbench_pack(pack),
            None => Ok(WorkbenchReport::default()),
        }
    }

    /// The stored appearance request the shell applies at boot.
    ///
    /// A script half owns its appearance policy and answers first. Without one — the
    /// browser's pywasm/JS chains and a plain session — the host settings store is the
    /// policy: the shell starts from its defaults, applies this request, and only then
    /// mirrors the result back through `set_view_state`. The request covers the grid,
    /// the axis cross and the gizmo, so one imported settings file drives every native
    /// appearance feature.
    fn appearance_view(&self) -> Result<CommandOutcome, String> {
        if let Some(outcome) = self
            .script
            .as_deref()
            .and_then(|host| host.appearance_view())
        {
            return Ok(outcome);
        }
        let request = {
            let state = self.state.borrow();
            let mut request = appearance_settings::request(state.settings.as_ref());
            // The provider's claim rides along: the store describes the user's policy,
            // and the claim is the loaded backend's, restored from its own switch.
            absorb_claim(&mut request, &state.provider_claim);
            request
        };
        Ok(CommandOutcome {
            ok: true,
            status: "stored settings".to_string(),
            view: Some(request),
            ..Default::default()
        })
    }

    fn set_view_state(&self, state: &ShellViewState) -> Result<(), String> {
        let mut inner = self.state.borrow_mut();
        inner.view = state.clone();
        let persisted = appearance_settings::store(inner.settings.as_ref(), &inner.view);
        drop(inner);
        persisted?;
        // Mirrored, not queried: a `FreeCADGui` command answers `IsChecked` from this,
        // so it has to be current before the next command can run. The local borrow is
        // released first — the script's copy is its own.
        if let Some(script) = &self.script {
            script.on_view_state_changed(state);
        }
        Ok(())
    }

    /// The grid's provider and spacing, for the header popover.
    ///
    /// A script half owns the provider registry and answers first. Without one there
    /// is no registry at all, yet the viewport still draws the native grid — so the
    /// popover would say "No grid provider" beside a grid the user can see, and would
    /// omit the step the card edits.
    fn grid_summary(&self) -> Result<GridSummary, String> {
        if let Some(summary) = self.script.as_deref().and_then(|host| host.grid_summary()) {
            // An empty summary is the closed "no provider" case, not a claim: the real
            // facade answers it whenever no provider mod is loaded, and the wasm facade
            // does while the provider registry is off (B18a step 5). This half still
            // draws the native ground in that case, so deferring is what keeps the
            // header from reading "none" beside a visible grid.
            if names_a_provider(
                summary.backend.as_deref(),
                summary.label.as_deref(),
                &summary.providers,
            ) {
                return Ok(summary);
            }
        }
        let view = self.state.borrow().view.clone();
        Ok(GridSummary {
            feature: "grid".to_string(),
            backend: Some("ferrocad".to_string()),
            // The id and label `mods/GridOverlay` registers for the same provider, so
            // the popover reads the same in both builds.
            label: Some("FerroCAD (native)".to_string()),
            spacing: Some(Quantity::new(view.grid_minor, Unit::Millimeter).user_string()),
            // Nothing switches: there is one provider in this build, and the registry
            // that would list a second is the script half's.
            providers: Vec::new(),
        })
    }

    /// The axis cross's provider and stem size, for the header popover.
    ///
    /// The same rule as [`grid_summary`](Self::grid_summary), and the same lie without it:
    /// a script half owns the registry and answers first, but without one the viewport
    /// still draws the native triad, so "No axis provider" would sit beside a visible
    /// axis cross. The stem rows are the popover's, in the pixels the style declares.
    fn axis_summary(&self) -> Result<AxisSummary, String> {
        if let Some(summary) = self.script.as_deref().and_then(|host| host.axis_summary()) {
            // Same rule as `grid_summary`: the closed empty summary defers, because the
            // native triad is what the viewport is drawing.
            if names_a_provider(
                summary.backend.as_deref(),
                summary.label.as_deref(),
                &summary.providers,
            ) {
                return Ok(summary);
            }
        }
        let view = self.state.borrow().view.clone();
        let px = |value: f64| {
            let text = format!("{value:.2}");
            format!("{} px", text.trim_end_matches('0').trim_end_matches('.'))
        };
        // A script half with a provider registry (the JS half, or a Python half whose
        // summary deferred) keeps its switch list even while the native backend is
        // active: the popover must still offer the other backend. A build with no
        // registry has nothing to list, which is the "one provider" case.
        let providers = self
            .script
            .as_deref()
            .map(|host| host.provider_features())
            .unwrap_or_default()
            .into_iter()
            .find(|feature| feature.feature == "axis")
            .map(|feature| feature.providers)
            .unwrap_or_default();
        Ok(AxisSummary {
            feature: "axis".to_string(),
            // The id and label `mods/AxisOverlay` registers for the same provider.
            backend: Some("ferrocad".to_string()),
            label: Some("FerroCAD (native)".to_string()),
            length: Some(px(view.axis.length)),
            width: Some(px(view.axis.width)),
            providers,
        })
    }

    /// Switch a feature's provider, and keep the choice.
    ///
    /// The popover and Dev Tools run this verb, while `Settings/<Feature>` writes the
    /// selector row; both are the composition's switch, so both land in the same store
    /// (see [`remember_provider`](Self::remember_provider)).
    fn set_provider(&mut self, feature: &str, backend: &str) -> Result<CommandOutcome, String> {
        let Some(outcome) = self
            .script_host()
            .and_then(|host| host.set_provider(feature, backend))
        else {
            return Ok(CommandOutcome::default());
        };
        if outcome.ok {
            self.record_switch(feature, backend, outcome.view.as_ref());
        }
        Ok(outcome)
    }

    /// The provider registry, as Dev Tools and the header's menus read it.
    ///
    /// A script half owns the registry and answers first, but a build without one still
    /// **has** providers: this half draws the grid and the axis cross from the presentation
    /// state, and B13/B15b made it answer their summaries. An empty list made that look
    /// like a build with no providers at all — the browser's Dev Tools listed nothing while
    /// its header named `FerroCAD (native)`.
    ///
    /// The merge is per feature, like `Settings/*`: a feature the script registered keeps
    /// the script's providers (its commands, its priorities), and a feature it did not
    /// register gets this half's single entry. The gizmo is deliberately absent — there is
    /// no `Settings/gizmo` card and no summary fallback for it yet (§7 defers both).
    fn provider_features(&self) -> Result<Vec<ProviderFeature>, String> {
        let mut features = self
            .script
            .as_deref()
            .map(|host| host.provider_features())
            .unwrap_or_default();
        for (feature, command) in [("grid", Some(catalog::VIEW_GRID_SETTINGS)), ("axis", None)] {
            if features.iter().any(|existing| existing.feature == feature) {
                continue;
            }
            features.push(native_provider(feature, command));
        }
        Ok(features)
    }

    fn set_selection(&self, items: &[SelectionItem]) -> Result<(), String> {
        // The shell owns the selection; the document needs it for `App_Move`, whose
        // delta applies to whatever is selected rather than to a named target.
        {
            let mut state = self.state.borrow_mut();
            state.selection = items.iter().map(|item| item.object.clone()).collect();
            state.selection.dedup();
        }
        if let Some(script) = &self.script {
            script.on_selection_changed(items);
            let refs: Vec<(&str, &[String])> = items
                .iter()
                .map(|item| (item.object.as_str(), item.elements.as_slice()))
                .collect();
            script.on_document_event(&DocumentEvent::selection(&refs, None));
        }
        Ok(())
    }

    fn set_visibility(
        &mut self,
        object: &str,
        visible: Option<bool>,
    ) -> Result<VisibilityOutcome, String> {
        self.edit(|_, document| {
            let Some(id) = document.get_by_name(object) else {
                return Ok((
                    VisibilityOutcome {
                        ok: false,
                        visible: false,
                        error: format!("no object {object}"),
                    },
                    None,
                ));
            };
            match in_transaction(document, "Toggle visibility", |document| {
                hide_object(document, id, visible).ok_or_else(|| format!("no object {object}"))
            }) {
                Ok(next) => Ok((
                    VisibilityOutcome {
                        ok: true,
                        visible: next,
                        error: String::new(),
                    },
                    Some(EditReport::new(
                        "Toggle visibility",
                        vec![object.to_string()],
                        None,
                    )),
                )),
                Err(error) => Ok((
                    VisibilityOutcome {
                        ok: false,
                        visible: false,
                        error,
                    },
                    None,
                )),
            }
        })
    }

    fn rotation_quaternion(&self, object: &str) -> Option<[f64; 4]> {
        // The stage is world-space with an identity placement, so the object's own
        // orientation is only in the document. `Rotation::q` is already `[w, x, y, z]`.
        self.with_document(|_, document| {
            let id = document.get_by_name(object)?;
            Some(current_placement(document, id)?.rotation.q)
        })
        .flatten()
    }

    fn evaluate(&self, code: &str) -> Result<EvalResult, String> {
        // An installed script surface is the interpreter: the document half has none
        // of its own, so without one there is nothing to evaluate against.
        match self.script.as_deref() {
            Some(host) => host.evaluate(code),
            None => Ok(EvalResult {
                ok: false,
                output: "this build has no Python interpreter".to_string(),
            }),
        }
    }

    fn set_property(
        &mut self,
        object: &str,
        property: &str,
        value: &str,
    ) -> Result<SetResult, String> {
        // A script-owned node first: `Settings/Grid` has no `PropertyContainer`, so the
        // document lookup below would refuse a row the tree just offered.
        let scripted = self
            .script
            .as_deref()
            .and_then(|host| host.set_extra_property(object, property, value));
        if let Some(result) = scripted {
            // The provider selector is the composition's switch, so its answer is kept
            // in the composition's store: the one key both halves restore from.
            if result.ok && property == "provider" {
                self.remember_provider(object, result.view.as_ref());
            }
            return Ok(result);
        }
        // A token is a compile-time constant, so this card is read-only. Name the row
        // that owns the ink where one does: "no setting GRID_INK on Settings/Theme"
        // would hide the only place the user can go.
        if theme_settings::is_node(object) {
            return Ok(refused(match theme_settings::setting_for(property) {
                Some(row) => format!(
                    "{property} is a theme token, not a setting: it is the default for {row}. Edit that row"
                ),
                None => format!(
                    "{property} is a theme token, not a setting: it is a constant in ferrocad_theme"
                ),
            }));
        }
        // Then this half's grid card, whose store is the mirrored presentation state.
        let view = self.state.borrow().view.clone();
        if let Some(result) = grid_settings::write(object, property, value, &view) {
            return Ok(result);
        }
        self.edit(|_, document| {
            let Some(id) = document.get_by_name(object) else {
                return Ok((refused(format!("no object {object}")), None));
            };

            if property == "Label" {
                in_transaction(document, "Rename", |document| {
                    document.set_label(id, value);
                    Ok(())
                })?;
                return Ok((
                    SetResult {
                        ok: true,
                        error: String::new(),
                        view: None,
                    },
                    Some(EditReport::new("Rename", vec![object.to_string()], None)),
                ));
            }

            let Some(current) = document
                .object(id)
                .and_then(|object| object.properties.get(property))
                .cloned()
            else {
                return Ok((refused(format!("no property {property}")), None));
            };
            if document
                .object(id)
                .is_some_and(|object| object.expressions.contains_key(property))
            {
                return Ok((refused(format!("{property} is set by an expression")), None));
            }
            let next = match ferrocad_core::present::coerce(&current, value) {
                Ok(next) => next,
                Err(error) => return Ok((refused(error), None)),
            };
            // One named transaction per edit: the property pane, the typed Move and a
            // transform commit all land in the undo history, as they do natively.
            document.open_transaction_named("Set property");
            if let Err(error) = document.set_property(id, property, next) {
                document.abort_transaction();
                return Ok((refused(error), None));
            }
            let recomputed = document.recompute();
            document.commit_transaction();
            match recomputed {
                Ok(executed) => {
                    let executed = object_names(document, &executed);
                    // A feature that refuses its input keeps its last good shape and
                    // reports the reason. That is document state, not a failed edit:
                    // the value was stored, so the pane keeps it.
                    let error = document
                        .object(id)
                        .and_then(|object| object.invalid.then(|| object.error.clone()))
                        .flatten()
                        .unwrap_or_default();
                    Ok((
                        SetResult {
                            ok: true,
                            error,
                            view: None,
                        },
                        Some(EditReport::new(
                            "Set property",
                            vec![object.to_string()],
                            Some(executed),
                        )),
                    ))
                }
                Err(error) => Ok((refused(error), None)),
            }
        })
    }

    fn run_command(&mut self, id: &str) -> Result<CommandOutcome, String> {
        // The Gui app owns the presentation verbs: the script flips the semantic store
        // and derives the provider claim, which the Rust arms below cannot. They stay as
        // the `?runtime=plain` fallback when no script half is installed, and for a
        // script that answers `None`.
        //
        // `claims` is the other direction: an explicit opt-in for a surface to execute
        // an id whose executor is the shell (D1's optional delegation). No host
        // implements it yet, so every shell-owned verb still runs here.
        match catalog::executor(id) {
            Executor::Script => {
                if let Some(outcome) = self.script.as_deref().and_then(|host| host.run_command(id))
                {
                    return Ok(outcome);
                }
            }
            Executor::Shell => {
                if let Some(outcome) = self.script.as_deref().and_then(|host| host.claims(id)) {
                    return Ok(outcome);
                }
            }
        }
        // `App_Open`/`App_Save` never arrive here: the shell owns both ids and asks
        // the host's `FilePicker` (S6). A backend only moves bytes.
        // The grid's settings are a node in the tree, so this verb only names it. The
        // script half owns the id (`Executor::Script`, B13b decides card vs modal);
        // this arm is what a build with no script half runs — the browser's `plain`
        // and `js`, and a wasm-Python host that registers no commands at all.
        if id == catalog::VIEW_GRID_SETTINGS {
            return Ok(CommandOutcome {
                ok: true,
                status: "grid settings".to_string(),
                select: Some(grid_settings::node_name()),
                ..Default::default()
            });
        }
        // The two object verbs are not view toggles: they hand the shell a session
        // (a gizmo mode, and for Move a token its form spends).
        if id == catalog::MOVE {
            let token = {
                let mut state = self.state.borrow_mut();
                state.move_dialogs += 1;
                format!("{MOVE_TOKEN}-{}", state.move_dialogs)
            };
            return Ok(CommandOutcome {
                ok: true,
                status: "move: drag a handle or type a value".to_string(),
                gizmo: Some(catalog::MOVE_GIZMO.to_string()),
                dialog: Some(catalog::move_dialog()),
                token: Some(token),
                ..Default::default()
            });
        }
        if id == catalog::ROTATE {
            return Ok(CommandOutcome {
                ok: true,
                status: "rotate: drag a ring".to_string(),
                gizmo: Some("rotate".to_string()),
                ..Default::default()
            });
        }
        if id == VISIBILITY {
            let selection = self.state.borrow().selection.clone();
            if selection.is_empty() {
                return Ok(CommandOutcome {
                    ok: false,
                    error: "nothing selected".to_string(),
                    ..Default::default()
                });
            }
            // One verb for the whole selection: if anything is still visible, hide
            // them all; otherwise show them all. One transaction, so one undo step.
            let visible = self
                .with_document(|_, document| selection_visible(document, &selection))
                .flatten();
            let hide = visible != Some(false);
            let verb = if hide { "Hide" } else { "Show" };
            let changed = self.edit(|_, document| {
                let (changed, touched) = in_transaction(document, verb, |document| {
                    let mut changed = 0;
                    let mut touched = Vec::new();
                    for name in &selection {
                        let Some(id) = document.get_by_name(name) else {
                            continue;
                        };
                        if hide_object(document, id, Some(!hide)).is_some() {
                            changed += 1;
                            touched.push(name.clone());
                        }
                    }
                    Ok((changed, touched))
                })?;
                Ok((changed, Some(EditReport::new(verb, touched, None))))
            })?;
            let verb = if hide { "hid" } else { "showed" };
            return Ok(CommandOutcome {
                ok: true,
                status: format!(
                    "{verb} {changed} object{}",
                    if changed == 1 { "" } else { "s" }
                ),
                ..Default::default()
            });
        }
        // Undo and redo are the document's history, not the shell's: they run against
        // the shared handle, so a script that undid something and a shell that undoes
        // next see one history.
        if id == UNDO || id == REDO {
            let undo = id == UNDO;
            let name = self.edit(|_, document| {
                let names = if undo {
                    document.undo_names()
                } else {
                    document.redo_names()
                };
                let name = names.first().cloned().unwrap_or_default();
                let moved = if undo {
                    document.undo()
                } else {
                    document.redo()
                };
                if !moved {
                    return Ok((None, None));
                }
                // Undo/redo apply the recorded values directly, so the objects that
                // executed are the ones the reverted transaction touched. That is
                // the only touched-set the history exposes (it returns only a flag).
                let executed = document.recompute()?;
                let executed = object_names(document, &executed);
                let transaction = if name.is_empty() {
                    if undo { "Undo" } else { "Redo" }.to_string()
                } else {
                    name.clone()
                };
                Ok((
                    Some(name),
                    Some(EditReport::new(
                        &transaction,
                        executed.clone(),
                        Some(executed),
                    )),
                ))
            })?;
            let verb = if undo { "undo" } else { "redo" };
            return Ok(match name {
                Some(name) => CommandOutcome {
                    ok: true,
                    status: history_status(verb, &name),
                    ..Default::default()
                },
                None => CommandOutcome {
                    ok: false,
                    error: format!("nothing to {verb}"),
                    ..Default::default()
                },
            });
        }

        // Draft owns `Draft_Snap_Lock` when its command is registered: it is the
        // header label's switch, and its `IsChecked` reads `Snapper.isEnabled()`.
        // Running the local fallback instead would move a check mark nothing shows.
        // The local switch stays for a build with no scripting surface.
        if id == SNAP {
            if let Some(outcome) = self.script.as_deref().and_then(|host| host.run_command(id)) {
                return Ok(outcome);
            }
        }

        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let (status, view) = match id {
            catalog::TOGGLE_GRID => {
                state.view.grid = !state.view.grid;
                (
                    format!("grid {}", if state.view.grid { "on" } else { "off" }),
                    Some(ViewRequest {
                        grid: Some(state.view.grid),
                        ..Default::default()
                    }),
                )
            }
            catalog::TOGGLE_AXIS_CROSS => {
                let on = !state.view.axis_cross;
                state.view.axis.enabled = on;
                (
                    format!("axes {}", if on { "on" } else { "off" }),
                    Some(ViewRequest {
                        axis_cross: Some(on),
                        ..Default::default()
                    }),
                )
            }
            catalog::TOGGLE_GIZMO => {
                let on = !state.view.gizmo.enabled;
                (
                    format!("gizmo {}", if on { "on" } else { "off" }),
                    Some(ViewRequest {
                        gizmo: Some(GizmoRequest {
                            enabled: Some(on),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                )
            }
            SNAP => {
                state.snap = !state.snap;
                (
                    format!("snap {}", if state.snap { "on" } else { "off" }),
                    None,
                )
            }
            catalog::VIEW_WORKPLANE => ("workplane: not wired in this backend".to_string(), None),
            FIT => (
                "fit".to_string(),
                Some(ViewRequest {
                    fit: Some(true),
                    ..Default::default()
                }),
            ),
            other => {
                // A command the scripting surface registered is not the document's:
                // ask it, and only report "not available" when it disclaims the id too.
                if let Some(outcome) = self.script.as_ref().and_then(|s| s.run_command(other)) {
                    return Ok(outcome);
                }
                return Ok(CommandOutcome {
                    ok: false,
                    error: format!("{other} is not available in this build"),
                    ..Default::default()
                });
            }
        };
        Ok(CommandOutcome {
            ok: true,
            status,
            view,
            ..Default::default()
        })
    }

    /// The typed half of the Move gesture: apply `(dx, dy, dz)` to the selection.
    ///
    /// The shell's Move form and the gizmo arrows commit through this one call, so a
    /// typed move and a dragged one cannot drift. The token is the one `App_Move`
    /// handed out; there is no pending Python callback to spend.
    fn dialog_accept(
        &mut self,
        token: &str,
        values: &serde_json::Value,
    ) -> Result<CommandOutcome, String> {
        if !token.starts_with(MOVE_TOKEN) {
            // Not this backend's dialog. A script surface opened it, if anything did.
            if let Some(outcome) = self
                .script
                .as_deref()
                .and_then(|host| host.dialog_accept(token, values))
            {
                return Ok(outcome);
            }
            return Ok(CommandOutcome {
                ok: false,
                error: format!("{token} is not a dialog this build opened"),
                ..Default::default()
            });
        }
        let delta = Vector3::new(
            values
                .get("dx")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
            values
                .get("dy")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
            values
                .get("dz")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
        );
        let selection = self.state.borrow().selection.clone();
        if selection.is_empty() {
            return Ok(CommandOutcome {
                ok: false,
                error: "nothing selected".to_string(),
                ..Default::default()
            });
        }
        let mut moved_names: Vec<String> = Vec::new();
        let outcome = match self.edit(|_, document| match translate(document, &selection, delta) {
            Ok((moved, executed)) => {
                moved_names = moved.clone();
                Ok((
                    CommandOutcome {
                        ok: true,
                        status: match moved.as_slice() {
                            [one] => format!("moved {one}"),
                            _ => format!("moved {} objects", moved.len()),
                        },
                        ..Default::default()
                    },
                    Some(EditReport::new("Move", moved, Some(executed))),
                ))
            }
            Err(error) => Ok((
                CommandOutcome {
                    ok: false,
                    error,
                    ..Default::default()
                },
                None,
            )),
        }) {
            Ok(outcome) => outcome,
            Err(error) => CommandOutcome {
                ok: false,
                error,
                ..Default::default()
            },
        };
        if outcome.ok {
            // The session boundary the Move form shares with the gizmo: one event after
            // the whole selection moved, with the delta that was applied.
            self.announce_event(&DocumentEvent::transform(
                &moved_names,
                &[delta.x, delta.y, delta.z],
                true,
            ));
        }
        Ok(outcome)
    }

    fn dialog_cancel(&mut self, token: &str) -> Result<CommandOutcome, String> {
        // A dialog the script opened has state of its own to drop.
        if let Some(outcome) = self
            .script
            .as_deref()
            .and_then(|host| host.dialog_cancel(token))
        {
            return Ok(outcome);
        }
        // Nothing is pending on this side: the values come back through
        // `dialog_accept`, and a cancelled form simply writes nothing.
        Ok(CommandOutcome::default())
    }

    /// A manipulator commit: the script's providers first, then the document's own.
    ///
    /// A commit arrives once, on mouse-up (a drag previews inside the viewport), so the
    /// interpreter round-trip is per gesture and not part of the drag. The script's
    /// providers own what a manipulator means for their objects — the generic
    /// `transform`/`apply` included, which is why a mod's placement edit and its undo
    /// label are the ones an edition sees. `None` from the script means no provider
    /// claims the pair, and the Rust arm below is the fallback (a build with no script,
    /// or one that disclaims the commit).
    ///
    /// The `transform` contract matches the native workbench's: `values` are the 16
    /// row-major elements of the **world-space** transform, composed on the left of the
    /// object's placement (`delta · placement`).
    fn apply_interaction(
        &mut self,
        commit: &InteractionCommit,
        object: &str,
    ) -> Result<ApplyResult, String> {
        if let Some(result) = self
            .script
            .as_deref()
            .and_then(|host| host.apply_interaction(commit, object))
        {
            return Ok(result);
        }
        // No script claimed it. Part's two manipulators are document edits this half can
        // make for itself — which is what a host with no interpreter (the browser, a
        // `--script-host=plain` desktop) has.
        match (commit.manipulator.as_str(), commit.action.as_str()) {
            (DRESS_UP, "fillet") => self.dress_up(commit, object, true),
            (DRESS_UP, "chamfer") => self.dress_up(commit, object, false),
            (PUSH_PULL, "extrude") | (PUSH_PULL, "pocket") => self.push_pull(commit, object),
            _ => apply_transform(self, commit, object),
        }
    }
}

/// The generic gizmo commit: `values` are the 16 row-major elements of the
/// world-space transform, composed on the left of the object's placement.
fn apply_transform(
    backend: &mut DocumentBackend,
    commit: &InteractionCommit,
    object: &str,
) -> Result<ApplyResult, String> {
    if commit.manipulator != TRANSFORM_ID || commit.action != "apply" {
        // A workbench's own commit (a BIM grip) knows its own feature type, so the
        // commit is the script's to apply; only when it disclaims the id is it
        // unavailable.
        return Ok(ApplyResult {
            ok: false,
            error: format!(
                "{} {} is not available in this build",
                commit.manipulator, commit.action
            ),
            failure: None,
        });
    }
    let Ok(elements) = <[f64; 16]>::try_from(commit.values.as_slice()) else {
        return Ok(ApplyResult {
            ok: false,
            error: "a transform commit needs 16 matrix values".to_string(),
            failure: None,
        });
    };
    let result = backend.edit(|_, document| {
        let Some(id) = document.get_by_name(object) else {
            return Ok((
                ApplyResult {
                    ok: false,
                    error: format!("no object {object}"),
                    failure: None,
                },
                None,
            ));
        };
        let Some(placement) = current_placement(document, id) else {
            return Ok((
                ApplyResult {
                    ok: false,
                    error: format!("{object} has no Placement"),
                    failure: None,
                },
                None,
            ));
        };
        let delta = Matrix4 { m: elements };
        let composed = delta.mul(&placement.to_matrix());
        let next = Placement::new(
            Vector3::new(composed.m[3], composed.m[7], composed.m[11]),
            Rotation::from_matrix(&composed),
        );
        // One transaction per commit, so a rotate ring drag is one undo step.
        let executed = in_transaction(document, "Transform", |document| {
            document.set_property(id, "Placement", Property::Placement(next))?;
            document.recompute()
        })?;
        Ok((
            ApplyResult {
                ok: true,
                error: String::new(),
                failure: None,
            },
            Some(EditReport::new(
                "Transform",
                vec![object.to_string()],
                Some(object_names(document, &executed)),
            )),
        ))
    })?;
    if result.ok {
        // The commit is applied; the session boundary is what `transform.committed`
        // reports, so a workbench can log it, chain a repeat, or tint its handles back.
        backend.announce_event(&DocumentEvent::transform(
            &[object.to_string()],
            &elements,
            true,
        ));
    }
    Ok(result)
}

/// The property editor's rows for one document object.
///
/// `Label` is a document-object field, not a property-container entry; FreeCAD
/// presents it as an ordinary row and so does the native backend, so it always
/// comes first.
/// This half's provider for one feature.
///
/// The id and label `mods/GridOverlay` and `mods/AxisOverlay` register, because it is the
/// same provider: `ferrocad` names the native implementation, and only the registry that
/// lists it differs by build. `command` is the settings row the provider owns (the built-in
/// `View_GridSettings` for the grid; the axis has no built-in yet, so `None`).
fn native_provider(feature: &str, command: Option<&str>) -> ProviderFeature {
    ProviderFeature {
        feature: feature.to_string(),
        providers: vec![GridProvider {
            backend: "ferrocad".to_string(),
            label: "FerroCAD (native)".to_string(),
            active: true,
            command: command.map(str::to_string),
        }],
    }
}

/// Whether a script's grid/axis summary names a provider it owns.
///
/// The facades answer a **closed empty** summary when their registry has no backend for
/// the feature: `backend: null`, `label: null`, `providers: []`. That is the answer on a
/// desktop with no provider mod, and on the browser's RustPython half until the registry
/// lands (B18a step 5). It is not a claim: this half still draws the native ground, so
/// taking it as the answer is what made the header read "none" beside a visible grid.
/// A summary that names a backend, a label, or a provider is a claim and answers first.
fn names_a_provider(
    backend: Option<&str>,
    label: Option<&str>,
    providers: &[GridProvider],
) -> bool {
    backend.is_some() || label.is_some() || !providers.is_empty()
}

pub fn property_rows(object: &ferrocad_core::DocumentObject) -> Vec<PropRow> {
    let mut rows = Vec::with_capacity(object.properties.len() + 1);
    // `Label` is a document-object field, not a property-container entry; FreeCAD
    // presents it as an ordinary row and so does the native backend.
    rows.push(PropRow {
        name: "Label".to_string(),
        label: String::new(),
        type_id: "App::PropertyString".to_string(),
        value: object.label.clone(),
        status: String::new(),
        editable: true,
        command: None,
        kind: "text".to_string(),
        min: None,
        max: None,
        unit: None,
        choices: Vec::new(),
    });

    for (name, value) in object.properties.iter() {
        // The synthesized row above is the one the editor edits. The archive can also
        // persist `Label` in the property container, and listing it twice would put two
        // rows in the pane.
        if name == "Label" {
            continue;
        }
        // One rule for both hosts: the kind and the text come from the value, so
        // a Part length reads as `10 mm` here exactly as it does natively.
        let kind = ferrocad_core::present::kind(value);
        let driven = object.expressions.contains_key(name);
        let (min, max) = match value {
            Property::FloatConstraint { min, max, .. } => (Some(*min), Some(*max)),
            Property::IntegerConstraint { min, max, .. } => (Some(*min as f64), Some(*max as f64)),
            _ => (None, None),
        };
        rows.push(PropRow {
            name: name.clone(),
            label: String::new(),
            value: ferrocad_core::present::format(value),
            status: object
                .properties
                .status(name)
                .map(|status| status_names(status).join(", "))
                .unwrap_or_default(),
            editable: kind.is_some() && !driven,
            command: None,
            type_id: value.type_name().to_string(),
            kind: kind
                .map(|kind| kind.as_str())
                .unwrap_or_default()
                .to_string(),
            min,
            max,
            // A document quantity carries its unit in the text; a schema row
            // declares one instead. `row_unit` reads either.
            unit: None,
            choices: match value {
                Property::Enumeration(values, _) => values.clone(),
                _ => Vec::new(),
            },
        });
    }
    rows
}
/// Move `names` by a world-space `delta`, one property write per object.
///
/// This is the native `App_Move` contract (`obj.Placement = delta * obj.Placement`),
/// applied to the placement's base only: a pure translation does not change the
/// rotation, so the rotation is kept as it is.
///
/// Returns the names that moved and the names the recompute executed, in order.
fn translate(
    document: &mut Document,
    names: &[String],
    delta: Vector3,
) -> Result<(Vec<String>, Vec<String>), String> {
    let ids: Vec<ObjectId> = names
        .iter()
        .filter_map(|name| document.get_by_name(name))
        .collect();
    if ids.is_empty() {
        return Err("nothing selected".to_string());
    }
    // One transaction for the whole selection: a typed move is one undo step.
    in_transaction(document, "Move", |document| {
        let mut moved = Vec::new();
        for id in ids {
            let Some(placement) = current_placement(document, id) else {
                continue;
            };
            let next = Placement::new(placement.base.add(&delta), placement.rotation);
            document.set_property(id, "Placement", Property::Placement(next))?;
            if let Some(name) = document.object(id).map(|object| object.name.clone()) {
                moved.push(name);
            }
        }
        let executed = document.recompute()?;
        let executed = object_names(document, &executed);
        Ok((moved, executed))
    })
}

/// The names of `ids`, in order, skipping any object the recompute removed.
fn object_names(document: &Document, ids: &[ObjectId]) -> Vec<String> {
    ids.iter()
        .filter_map(|id| document.object(*id))
        .map(|object| object.name.clone())
        .collect()
}

/// The status line for an undo or redo: the transaction's name when it has one.
fn history_status(verb: &str, name: &str) -> String {
    if name.is_empty() {
        verb.to_string()
    } else {
        format!("{verb}: {name}")
    }
}

/// Run `edit` inside one named transaction, aborting it when `edit` fails.
///
/// A transaction is what puts an edit into the document's undo stack; the shell's
/// `App_Undo`/`App_Redo` then find it by name.
fn in_transaction<T>(
    document: &mut Document,
    name: &str,
    edit: impl FnOnce(&mut Document) -> Result<T, String>,
) -> Result<T, String> {
    document.open_transaction_named(name);
    match edit(document) {
        Ok(value) => {
            document.commit_transaction();
            Ok(value)
        }
        Err(error) => {
            document.abort_transaction();
            Err(error)
        }
    }
}

/// The object's placement property, if it has one.
fn current_placement(document: &Document, id: ObjectId) -> Option<Placement> {
    match document.object(id)?.properties.get("Placement")? {
        Property::Placement(placement) => Some(*placement),
        _ => None,
    }
}

/// Apply a visibility change to one object; `None` toggles.
///
/// Returns the state that now applies, or `None` when the object is gone. The switch is
/// a document `Visibility` property (added on first use, as the native backend does),
/// not a display-only flag: that is what puts a hide in the undo history and what
/// `stage_meshes` reads.
///
/// The caller owns the transaction; this only writes the property.
pub fn hide_object(document: &mut Document, id: ObjectId, visible: Option<bool>) -> Option<bool> {
    let object = document.object(id)?;
    let current = visibility_property(object)
        .or_else(|| object.view.as_ref().map(|view| view.visibility))
        .unwrap_or(true);
    let next = visible.unwrap_or(!current);
    if object.properties.get(VISIBILITY_PROPERTY).is_some() {
        document
            .set_property(id, VISIBILITY_PROPERTY, Property::Bool(next))
            .ok()?;
    } else {
        // A fresh boolean defaults to false, so the first write states the value
        // explicitly; `add_property` records it, so undo removes it again.
        document
            .add_property(
                id,
                VISIBILITY_PROPERTY,
                Property::Bool(next),
                0,
                "Base",
                "Whether the object is shown",
            )
            .ok()?;
    }
    Some(next)
}

/// Whether one named object is currently drawn.
fn object_visible(document: &Document, name: &str) -> bool {
    document
        .get_by_name(name)
        .and_then(|id| document.object(id))
        .map(ferrocad_core::is_visible)
        .unwrap_or(true)
}

/// Whether the whole selection is drawn: `None` when nothing is selected.
fn selection_visible(document: &Document, selection: &[String]) -> Option<bool> {
    if selection.is_empty() {
        return None;
    }
    Some(selection.iter().all(|name| object_visible(document, name)))
}

/// The process-wide document registry (`FreeCAD.ActiveDocument`).
///
/// A poisoned lock still has a usable registry: the panic that poisoned it was in
/// somebody else's callback, and refusing to read the documents afterwards would turn
/// that into a dead application.
fn registry() -> std::sync::MutexGuard<'static, ferrocad_core::Application> {
    ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// A document handle, locked. Same rule as [`registry`]: a panic elsewhere does not
/// make the document unreadable.
fn lock(handle: &DocumentHandle) -> std::sync::MutexGuard<'_, Document> {
    handle.lock().unwrap_or_else(|error| error.into_inner())
}

/// One document as a model-tree node.
///
/// `active` is the shell's subject: the tree marks it, and the shell follows it for
/// the title and the save name. The core names documents — a *label* is a field of the
/// Python wrapper — so `label` repeats the name here.
fn document_node(name: &str, handle: &DocumentHandle, active: bool) -> DocumentNode {
    let document = lock(handle);
    DocumentNode {
        name: name.to_string(),
        label: name.to_string(),
        active,
        objects: document
            .object_ids()
            .iter()
            .filter_map(|id| document.object(*id))
            .map(|object| ObjectNode {
                name: object.name.clone(),
                label: object.label.clone(),
                type_id: object.type_id.clone(),
            })
            .collect(),
        undo_names: document.undo_names(),
        redo_names: document.redo_names(),
        modified: document.is_modified(),
    }
}

/// Seed the script half's own parameter store from the host store.
///
/// The browser's Python `FreeCAD.ParamGet` is memory-only, so the imported file's
/// values would otherwise never reach `FerroCAD.Grid`/`Axis`/`Gizmo`, the provider
/// registry, or a mod's private knobs (the Coin grid's colour, for one); the host's
/// request and the script's would then disagree. A script half with no parameter
/// store ignores the call (the trait default).
fn seed_script_settings(script: &dyn ScriptHost, settings: &dyn SettingsBackend) {
    for group in settings.groups() {
        for name in settings.names(&group) {
            for kind in [
                SettingKind::Bool,
                SettingKind::Int,
                SettingKind::Float,
                SettingKind::String,
            ] {
                if let Some(value) = settings.get(&group, &name, kind) {
                    script.set_setting(&group, &name, &value);
                    break;
                }
            }
        }
    }
}

/// The backend `feature`'s provider selector last chose, if the store holds one.
fn stored_provider(settings: &dyn SettingsBackend, feature: &str) -> Option<String> {
    match settings.get(PROVIDER_GROUP, feature, SettingKind::String)? {
        SettingValue::String(backend) if !backend.is_empty() => Some(backend),
        _ => None,
    }
}

/// Fold a provider's claim (`axis.overlay`, `grid_overlay`) into a view request.
///
/// The claim is the loaded backend's, never a user setting, so it is copied as stated
/// and nothing else of `claim` is taken: the drawing policy belongs to the store.
fn absorb_claim(into: &mut ViewRequest, claim: &ViewRequest) {
    if let Some(overlay) = claim.axis.as_ref().and_then(|axis| axis.overlay) {
        into.axis.get_or_insert_with(Default::default).overlay = Some(overlay);
    }
    if let Some(overlay) = claim.grid_overlay {
        into.grid_overlay = Some(overlay);
    }
}

/// Decode a saved document and rebuild it with the engine's kernel.
///
/// Asking the engine to register its object types first is what lets `decode_fcstd`
/// restore a kernel-owned property payload through the property-type registry rather
/// than skipping it. Registration is idempotent (an engine keeps the first backend),
/// so this is the same path an opened file and the embedded sample take.
fn decode_document(engine: &dyn DocumentEngine, bytes: &[u8]) -> Result<Document, String> {
    engine.register_types();
    let saved = ferrocad_core::fcstd::decode_fcstd(bytes).map_err(|error| error.to_string())?;
    let mut document = Document::from_saved(&saved);
    document.recompute()?;
    Ok(document)
}

/// The object's document `Visibility` switch, when it has one.
///
/// The native backend keeps visibility on the view object; here the first hide adds a
/// document property so the edit is undoable and appears in the property pane.
fn visibility_property(object: &ferrocad_core::DocumentObject) -> Option<bool> {
    match object.properties.get(VISIBILITY_PROPERTY)? {
        Property::Bool(value) => Some(*value),
        _ => None,
    }
}

/// The object's own origin in world space (the placement's base point), which the
/// transform triad hugs and a rotate pivot turns about.
fn placement_base(object: &ferrocad_core::DocumentObject) -> Option<[f32; 3]> {
    ferrocad_core::origin(object).map(|[x, y, z]| [x as f32, y as f32, z as f32])
}

/// The `display` string a document object asks for.
///
/// A workbench's convention is stored as document data — `DisplayMode` (an
/// `App::PropertyEnumeration`) and the `Part::DatumPlane` type for the translucent
/// card — so the document half reads it instead of asking the display hook. A mod
/// that draws an object some other way still answers through that hook and replaces
/// this row by name.
fn display_key(object: &ferrocad_core::DocumentObject) -> &'static str {
    if object.type_id == "Part::DatumPlane" {
        return "glass";
    }
    let mode = match object.properties.get("DisplayMode") {
        Some(Property::Enumeration(values, index)) => values.get(*index).map(String::as_str),
        Some(Property::String(text)) => Some(text.as_str()),
        _ => None,
    };
    match mode {
        Some("Shaded") => "shaded",
        Some("Wireframe") => "wireframe",
        _ => "shaded_edges",
    }
}

/// The object's surface colour: its view state's effective colour, or the Part default.
fn object_color(object: &ferrocad_core::DocumentObject) -> [f32; 4] {
    match ferrocad_core::effective_color(object) {
        Some(color) => [
            color[0] as f32,
            color[1] as f32,
            color[2] as f32,
            color[3] as f32,
        ],
        None => DEFAULT_COLOR,
    }
}

/// A refused edit: `ok` is false, so the pane keeps the old value and shows why.
fn refused(error: String) -> SetResult {
    SetResult {
        ok: false,
        error,
        view: None,
    }
}


/// A commit this half cannot apply, in the verdict shape the seam uses.
fn apply_refused(error: impl Into<String>) -> ApplyResult {
    ApplyResult {
        ok: false,
        error: error.into(),
        failure: None,
    }
}

/// One command row the shared catalogue does not carry.
///
/// Only the fields this backend sets differ; the rest keep the shell's defaults.
fn row(id: &str, menu: &str, surface: &str) -> CommandInfo {
    CommandInfo {
        id: id.to_string(),
        menu: menu.to_string(),
        tooltip: menu.to_string(),
        accel: String::new(),
        group: "View".to_string(),
        cmd_type: "ForView".to_string(),
        surface: surface.to_string(),
        short: String::new(),
        tone: String::new(),
        category: String::new(),
        target: String::new(),
        gate: String::new(),
        wheel_group: String::new(),
        parent: String::new(),
        wheel: false,
        enabled: true,
        checked: false,
        checkable: false,
        dev_only: false,
        // The browser host's view switches carry no icon of their own; the shell
        // falls back to the command id, exactly as `catalog` does for an iconless row.
        pixmap: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use ferrocad_inventor::{EventListener, Scene};
    use ferrocad_shell_api::app::{NoopListener, ScriptHost};
    use ferrocad_shell_api::events::DocumentEvent;
    use ferrocad_shell_api::settings::{SettingKind, SettingValue};
    use ferrocad_shell_api::types::{
        AxisSummary, GpuPreferenceOutcome, GridProvider, GridSummary, ProviderFeature,
        SelectionRequest, WorkbenchReport,
    };
    use ferrocad_shell_api::view::AxisRequest;

    use super::*;

    /// The synthetic node the fake script owns: in the tree, absent from the document.
    const SETTINGS_GRID: &str = "Settings/Grid";

    /// The node the provider tests switch backends on.
    const SETTINGS_AXIS: &str = "Settings/Axis";

    /// The manipulator id the fake script owns, so a test can prove the commit order.
    const SCRIPTED: &str = "scripted_grip";

    /// What the fake records, kept outside the boxed host so a test can read it back.
    #[derive(Default)]
    struct Recorded {
        selected: Mutex<Vec<SelectionItem>>,
        view: Mutex<Option<ShellViewState>>,
        requests: Mutex<Vec<SelectionRequest>>,
        events: Mutex<Vec<DocumentEvent>>,
        /// Every dialog token the document half forwarded, in order.
        dialogs: Mutex<Vec<String>>,
        /// Every interaction commit a provider claimed, by object name.
        interactions: Mutex<Vec<String>>,
        /// Every setting the host store seeded into the script's parameter store.
        settings: Mutex<Vec<(String, String, SettingValue)>>,
        /// Every provider the host asked the script to make active, in order.
        providers: Mutex<Vec<String>>,
    }

    /// The script half the tests install.
    ///
    /// It claims one synthetic node, one synthetic property and one dialog token, and
    /// records what the backend mirrored into it. Everything it does not own keeps the
    /// trait's default, so each test also exercises the fall-through.
    struct FakeHost {
        log: Arc<Recorded>,
    }

    impl ScriptHost for FakeHost {
        fn evaluate(&self, code: &str) -> Result<EvalResult, String> {
            Ok(EvalResult {
                ok: true,
                output: format!("ran {code}"),
            })
        }

        fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
            Ok(WorkbenchReport::default())
        }

        fn tool(&self, name: &str) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
            Err(format!("no tool {name}"))
        }

        fn tool_command(&self, _name: &str, _verb: &str) -> bool {
            false
        }

        fn inventor_scene(&self) -> Result<Scene, String> {
            Ok(Scene::default())
        }

        fn event_listener(&self) -> Box<dyn EventListener> {
            Box::new(NoopListener)
        }

        fn extra_tree_nodes(&self) -> Vec<DocumentNode> {
            vec![DocumentNode {
                name: SETTINGS_GRID.to_string(),
                label: "Grid".to_string(),
                // A synthetic node, not a document: the shell never follows it.
                active: false,
                objects: Vec::new(),
                undo_names: Vec::new(),
                redo_names: Vec::new(),
                modified: false,
            }]
        }

        fn extra_properties(&self, object: &str) -> Option<Vec<PropRow>> {
            (object == SETTINGS_GRID).then(|| {
                vec![PropRow {
                    name: "Spacing".to_string(),
                    label: String::new(),
                    type_id: "App::PropertyLength".to_string(),
                    value: "10 mm".to_string(),
                    status: String::new(),
                    editable: true,
                    command: None,
                    kind: "quantity".to_string(),
                    min: None,
                    max: None,
                    unit: Some("mm".to_string()),
                    choices: Vec::new(),
                }]
            })
        }

        fn set_extra_property(
            &self,
            object: &str,
            property: &str,
            value: &str,
        ) -> Option<SetResult> {
            (object == SETTINGS_GRID).then(|| SetResult {
                ok: property == "Spacing",
                error: format!("{object}.{property} = {value}"),
                view: None,
            })
        }

        fn on_selection_changed(&self, items: &[SelectionItem]) {
            *self.log.selected.lock().unwrap() = items.to_vec();
        }

        fn take_selection_requests(&self) -> Vec<SelectionRequest> {
            std::mem::take(&mut *self.log.requests.lock().unwrap())
        }

        fn on_view_state_changed(&self, state: &ShellViewState) {
            *self.log.view.lock().unwrap() = Some(state.clone());
        }

        fn set_setting(&self, group: &str, name: &str, value: &SettingValue) {
            self.log
                .settings
                .lock()
                .unwrap()
                .push((group.to_string(), name.to_string(), value.clone()));
        }

        fn on_document_event(&self, event: &DocumentEvent) {
            self.log.events.lock().unwrap().push(event.clone());
        }

        fn appearance_view(&self) -> Option<CommandOutcome> {
            Some(CommandOutcome {
                ok: true,
                status: "scripted appearance".to_string(),
                ..Default::default()
            })
        }

        fn grid_summary(&self) -> Option<GridSummary> {
            Some(GridSummary {
                feature: "grid".to_string(),
                backend: Some("scripted".to_string()),
                ..Default::default()
            })
        }

        fn axis_summary(&self) -> Option<AxisSummary> {
            Some(AxisSummary {
                feature: "axis".to_string(),
                backend: Some("scripted".to_string()),
                length: Some("80 px".to_string()),
                ..Default::default()
            })
        }

        fn provider_features(&self) -> Vec<ProviderFeature> {
            vec![ProviderFeature {
                feature: "grid".to_string(),
                providers: vec![GridProvider {
                    backend: "scripted".to_string(),
                    active: true,
                    ..Default::default()
                }],
            }]
        }

        fn set_provider(&self, feature: &str, backend: &str) -> Option<CommandOutcome> {
            (feature == "grid").then(|| CommandOutcome {
                ok: true,
                status: format!("grid: {backend}"),
                ..Default::default()
            })
        }

        fn refresh_providers(&self, feature: &str) -> Option<CommandOutcome> {
            (feature == "grid").then(|| CommandOutcome {
                ok: true,
                status: "grid refreshed".to_string(),
                ..Default::default()
            })
        }

        fn provider_skin(&self, feature: &str) -> Option<String> {
            (feature == "grid").then(|| "// scripted wgsl".to_string())
        }

        fn manipulator_specs(
            &self,
            object: &str,
            element: Option<&str>,
        ) -> Option<Vec<serde_json::Value>> {
            (object == "Box" && element == Some("Edge1"))
                .then(|| vec![serde_json::json!({ "kind": "fillet" })])
        }

        fn dialog_accept(&self, token: &str, values: &serde_json::Value) -> Option<CommandOutcome> {
            self.log.dialogs.lock().unwrap().push(token.to_string());
            (token == DIALOG).then(|| CommandOutcome {
                ok: true,
                status: format!("accepted {values}"),
                ..Default::default()
            })
        }

        fn dialog_cancel(&self, token: &str) -> Option<CommandOutcome> {
            self.log.dialogs.lock().unwrap().push(token.to_string());
            (token == DIALOG).then(|| CommandOutcome {
                ok: true,
                status: "cancelled".to_string(),
                ..Default::default()
            })
        }

        /// One manipulator id is the script's. The shared transform is disclaimed on
        /// purpose: that is the fall-through the document arm exists for.
        fn apply_interaction(
            &self,
            commit: &InteractionCommit,
            object: &str,
        ) -> Option<ApplyResult> {
            if commit.manipulator != SCRIPTED {
                return None;
            }
            self.log
                .interactions
                .lock()
                .unwrap()
                .push(object.to_string());
            Some(ApplyResult {
                ok: true,
                error: String::new(),
                failure: None,
            })
        }

        fn gpu_adapter(&self) -> Option<String> {
            Some("high".to_string())
        }

        fn set_gpu_adapter(&self, value: &str) -> Option<GpuPreferenceOutcome> {
            Some(GpuPreferenceOutcome {
                ok: value == "high",
                value: value.to_string(),
                error: String::new(),
            })
        }
    }

    /// A dialog token only the script knows: `MOVE_TOKEN` prefixed tokens stay the
    /// document backend's, everything else is the script's to answer.
    const DIALOG: &str = "py-dialog-1";

    /// The tree's document nodes: everything but the synthetic settings card.
    ///
    /// The card is not a document — the shell never follows it, and it exists in a
    /// build with no documents at all — so a test about documents asks for these.
    fn documents(backend: &DocumentBackend) -> Vec<DocumentNode> {
        backend
            .model_tree()
            .unwrap()
            .into_iter()
            .filter(|node| !grid_settings::owns(&node.name))
            .collect()
    }

    /// A test engine whose sample is one `Box` that recomputes.
    ///
    /// The document half's own sample is empty (it links no kernel), but a test that
    /// asserts an edit, an undo announcement or a typed move needs an object that
    /// recomputes and carries `Length`/`Placement`. This is the smallest such
    /// fixture: one registered type, no geometry.
    struct SampleBox;

    impl ferrocad_core::object_registry::ObjectType for SampleBox {
        fn default_properties(&self) -> Vec<(String, Property, u32)> {
            vec![
                (
                    "Length".to_string(),
                    Property::Quantity(Quantity::new(10.0, Unit::Millimeter)),
                    ferrocad_core::prop_status::NONE,
                ),
                (
                    "Placement".to_string(),
                    Property::Placement(Placement::identity()),
                    ferrocad_core::prop_status::NONE,
                ),
            ]
        }
    }

    impl DocumentEngine for SampleBox {
        fn register_types(&self) {
            ferrocad_core::object_registry::register("Test::Box", Arc::new(SampleBox));
            ferrocad_core::object_registry::register("Test::Fillet", Arc::new(SampleFillet));
        }

        fn sample(&self) -> (Document, Option<String>) {
            self.register_types();
            let mut document = Document::new();
            document.add_object("Box", "Test::Box");
            // A dependency, so a recompute of the box also executes the feature that
            // consumes it — the announcement test is about that path, not one object.
            let fillet = document.add_object("Fillet", "Test::Fillet");
            let _ = document.set_property(
                fillet,
                "Base",
                Property::LinkSub("Box".to_string(), Vec::new()),
            );
            let _ = document.recompute();
            (document, None)
        }
    }

    /// The fixture's dependent feature: it links `Box` and recomputes after it.
    struct SampleFillet;

    impl ferrocad_core::object_registry::ObjectType for SampleFillet {
        fn default_properties(&self) -> Vec<(String, Property, u32)> {
            vec![(
                "Base".to_string(),
                Property::LinkSub(String::new(), Vec::new()),
                ferrocad_core::prop_status::NONE,
            )]
        }
    }

    fn backend_with_script() -> (DocumentBackend, Arc<Recorded>) {
        let log = Arc::new(Recorded::default());
        let backend = DocumentBackend::with_engine(SampleBox)
            .with_script_host(Box::new(FakeHost { log: log.clone() }));
        (backend, log)
    }

    /// Drain the events the fake recorded, so a test asserts on one edit only.
    fn take_events(log: &Arc<Recorded>) -> Vec<DocumentEvent> {
        std::mem::take(&mut *log.events.lock().unwrap())
    }

    #[test]
    fn the_tree_carries_the_nodes_the_script_owns() {
        let (backend, _) = backend_with_script();
        let tree = backend.model_tree().unwrap();
        // The document's own root first, then what the script appended.
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].name, DOCUMENT);
        assert_eq!(tree[1].name, SETTINGS_GRID);
        assert!(tree[0].objects.iter().any(|object| object.name == "Box"));
    }

    #[test]
    fn a_script_owned_node_is_read_before_the_document() {
        let (backend, _) = backend_with_script();
        // `Settings/Grid` is not in the document: without the intercept this answers
        // an empty list and the tree row the shell just showed would open blank.
        let rows = backend.properties(SETTINGS_GRID).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Spacing");
        assert_eq!(rows[0].value, "10 mm");
    }

    #[test]
    fn a_document_object_still_reads_from_the_document() {
        let (backend, _) = backend_with_script();
        let rows = backend.properties("Box").unwrap();
        // The script declined this object (`None`), so the document answered.
        assert!(rows.iter().any(|row| row.name == "Label"));
        assert!(rows.iter().any(|row| row.name == "Length"));
    }

    #[test]
    fn a_script_owned_property_is_written_without_the_document() {
        let (mut backend, _) = backend_with_script();
        let before = backend.model_tree().unwrap()[0].objects.len();
        let result = backend
            .set_property(SETTINGS_GRID, "Spacing", "25 mm")
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.error, "Settings/Grid.Spacing = 25 mm");
        // It never reached the document: nothing was created to hold it.
        assert_eq!(backend.model_tree().unwrap()[0].objects.len(), before);
    }

    #[test]
    fn the_selection_and_view_state_are_mirrored_to_the_script() {
        let (backend, log) = backend_with_script();
        let items = vec![SelectionItem::with_elements("Box", vec!["Face6".into()])];
        backend.set_selection(&items).unwrap();
        backend
            .set_view_state(&ShellViewState {
                grid: true,
                ..Default::default()
            })
            .unwrap();
        // The fake records what the backend mirrored, so a forwarding that silently
        // stopped would leave these empty.
        assert_eq!(log.selected.lock().unwrap().as_slice(), items.as_slice());
        assert!(log.view.lock().unwrap().as_ref().unwrap().grid);
    }

    #[test]
    fn the_host_store_seeds_the_script_parameter_store() {
        let log = Arc::new(Recorded::default());
        let settings = MemorySettings::default();
        settings
            .set(appearance_settings::AXIS_GROUP, "length", 400.0.into())
            .unwrap();
        settings
            .set(grid_settings::GROUP, "enabled", true.into())
            .unwrap();

        let _backend = DocumentBackend::new()
            .with_script_host(Box::new(FakeHost { log: log.clone() }))
            .with_settings_backend(Box::new(settings));

        let seeded = log.settings.lock().unwrap();
        assert!(
            seeded.iter().any(|(group, name, value)| {
                group == appearance_settings::AXIS_GROUP
                    && name == "length"
                    && value == &SettingValue::Float(400.0)
            }),
            "the axis length crossed into the script: {seeded:?}"
        );
        assert!(
            seeded.iter().any(|(group, name, value)| {
                group == grid_settings::GROUP
                    && name == "enabled"
                    && value == &SettingValue::Bool(true)
            }),
            "the grid toggle crossed into the script: {seeded:?}"
        );
    }

    /// A script half with two axis providers, so a switch has somewhere to go.
    ///
    /// It answers `Settings/Axis`'s `provider` row by switching itself, exactly as the
    /// Python facade and the JS page do, and states the claim both overlays state
    /// (`axis.overlay`), so a test can watch a restored switch reach the presentation
    /// state as well as the store.
    struct SwitchHost {
        log: Arc<Recorded>,
        active: Mutex<&'static str>,
        /// Whether the mode has booted. `false` models the desktop, where the registry
        /// does not exist until the interpreter has run: its mods register on boot.
        registered: Mutex<bool>,
    }

    /// The backends `SwitchHost` lists, as `(id, label)`.
    const SWITCH_BACKENDS: [(&str, &str); 2] =
        [("ferrocad", "FerroCAD (native)"), ("js", "Axis Cross (JS)")];

    impl SwitchHost {
        fn new(log: Arc<Recorded>) -> Self {
            Self {
                log,
                active: Mutex::new("ferrocad"),
                registered: Mutex::new(true),
            }
        }

        /// The same, but with no provider in the registry until [`bootstrap`] runs.
        fn unbooted(log: Arc<Recorded>) -> Self {
            let host = Self::new(log);
            *host.registered.lock().unwrap() = false;
            host
        }

        /// Make `backend` active, accepting the id or the label the form shows.
        fn switch(&self, backend: &str) {
            let Some((id, _)) = SWITCH_BACKENDS
                .iter()
                .find(|(id, label)| *id == backend || *label == backend)
            else {
                return;
            };
            *self.active.lock().unwrap() = id;
            self.log.providers.lock().unwrap().push((*id).to_string());
        }

        fn active(&self) -> &'static str {
            *self.active.lock().unwrap()
        }
    }

    impl ScriptHost for SwitchHost {
        fn evaluate(&self, _code: &str) -> Result<EvalResult, String> {
            Err("no console".to_string())
        }

        fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
            Ok(WorkbenchReport::default())
        }

        fn tool(&self, name: &str) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
            Err(format!("no tool {name}"))
        }

        fn tool_command(&self, _name: &str, _verb: &str) -> bool {
            false
        }

        fn inventor_scene(&self) -> Result<Scene, String> {
            Ok(Scene::default())
        }

        fn event_listener(&self) -> Box<dyn EventListener> {
            Box::new(NoopListener)
        }

        fn bootstrap(&self) -> Result<Option<Bootstrap>, String> {
            *self.registered.lock().unwrap() = true;
            Ok(None)
        }

        fn extra_properties(&self, object: &str) -> Option<Vec<PropRow>> {
            (object == SETTINGS_AXIS).then(|| {
                let active = self.active();
                vec![PropRow {
                    name: "provider".to_string(),
                    label: String::new(),
                    type_id: "App::PropertyEnumeration".to_string(),
                    value: SWITCH_BACKENDS
                        .iter()
                        .find(|(id, _)| *id == active)
                        .map(|(_, label)| (*label).to_string())
                        .unwrap_or_default(),
                    status: "provider".to_string(),
                    editable: true,
                    command: None,
                    kind: "enum".to_string(),
                    min: None,
                    max: None,
                    unit: None,
                    choices: SWITCH_BACKENDS
                        .iter()
                        .map(|(id, _)| (*id).to_string())
                        .collect(),
                }]
            })
        }

        fn set_extra_property(
            &self,
            object: &str,
            property: &str,
            value: &str,
        ) -> Option<SetResult> {
            (object == SETTINGS_AXIS && property == "provider").then(|| {
                self.switch(value);
                SetResult {
                    ok: true,
                    error: String::new(),
                    view: None,
                }
            })
        }

        fn provider_features(&self) -> Vec<ProviderFeature> {
            if !*self.registered.lock().unwrap() {
                return Vec::new();
            }
            let active = self.active();
            vec![ProviderFeature {
                feature: "axis".to_string(),
                providers: SWITCH_BACKENDS
                    .iter()
                    .map(|(backend, label)| GridProvider {
                        backend: (*backend).to_string(),
                        label: (*label).to_string(),
                        active: *backend == active,
                        ..Default::default()
                    })
                    .collect(),
            }]
        }

        fn set_provider(&self, feature: &str, backend: &str) -> Option<CommandOutcome> {
            (feature == "axis").then(|| {
                self.switch(backend);
                CommandOutcome {
                    ok: true,
                    status: format!("axis: {backend}"),
                    view: Some(ViewRequest {
                        axis: Some(AxisRequest {
                            overlay: Some(self.active() == "js"),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }
            })
        }
    }

    /// The selector's write is kept in the composition's store, under the key the
    /// Python facade reads: that is what lets a backend only the page lists (the JS axis
    /// cross) be the one that comes back at the next boot.
    #[test]
    fn a_provider_switch_is_stored_where_both_halves_read_it() {
        let log = Arc::new(Recorded::default());
        let settings = MemorySettings::default();
        let mut backend = DocumentBackend::new()
            .with_script_host(Box::new(SwitchHost::new(log.clone())))
            .with_settings_backend(Box::new(settings.clone()));

        let result = backend
            .set_property(SETTINGS_AXIS, "provider", "Axis Cross (JS)")
            .expect("the row is the script's");
        assert!(result.ok, "{result:?}");
        assert_eq!(
            log.providers.lock().unwrap().as_slice(),
            ["js"],
            "the host performed the switch"
        );
        assert_eq!(
            settings.get(PROVIDER_GROUP, "axis", SettingKind::String),
            Some(SettingValue::String("js".to_string())),
            "the choice landed in the shared group"
        );
    }

    /// The popover and Dev Tools switch through `set_provider` rather than the settings
    /// row; both entry points store the choice, so a click in the header survives a
    /// restart exactly like an edit in `Settings/Axis`.
    #[test]
    fn a_popover_switch_is_stored_as_well() {
        let log = Arc::new(Recorded::default());
        let settings = MemorySettings::default();
        let mut backend = DocumentBackend::new()
            .with_script_host(Box::new(SwitchHost::new(log.clone())))
            .with_settings_backend(Box::new(settings.clone()));

        let outcome = backend
            .set_provider("axis", "js")
            .expect("the host performs the switch");
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(
            settings.get(PROVIDER_GROUP, "axis", SettingKind::String),
            Some(SettingValue::String("js".to_string())),
            "the header's switch is in the composition's store"
        );
        let view = backend
            .appearance_view()
            .expect("the presentation state answers")
            .view
            .expect("it carries a request");
        assert_eq!(
            view.axis.and_then(|axis| axis.overlay),
            Some(true),
            "and its claim rides the request the shell applies"
        );
    }

    /// A stored choice is re-applied through the host's own switch at boot, in either
    /// build order, and the switch's claim reaches the state the shell reads — no command
    /// runs before the first frame to hand it over.
    #[test]
    fn a_stored_provider_is_restored_at_boot() {
        for store_first in [true, false] {
            let log = Arc::new(Recorded::default());
            let settings = MemorySettings::default();
            settings
                .set(
                    PROVIDER_GROUP,
                    "axis",
                    SettingValue::String("js".to_string()),
                )
                .unwrap();
            let host = Box::new(SwitchHost::new(log.clone()));
            let backend = if store_first {
                DocumentBackend::new()
                    .with_settings_backend(Box::new(settings.clone()))
                    .with_script_host(host)
            } else {
                DocumentBackend::new()
                    .with_script_host(host)
                    .with_settings_backend(Box::new(settings.clone()))
            };

            assert_eq!(
                log.providers.lock().unwrap().as_slice(),
                ["js"],
                "the stored backend was made active (store first: {store_first})"
            );
            let view = backend
                .appearance_view()
                .expect("the presentation state answers")
                .view
                .expect("it carries a request");
            assert_eq!(
                view.axis.and_then(|axis| axis.overlay),
                Some(true),
                "the restored switch's claim is in the boot state (store first: {store_first})"
            );
            assert_eq!(
                settings.get(PROVIDER_GROUP, "axis", SettingKind::String),
                Some(SettingValue::String("js".to_string())),
                "a restore is a read, not a rewrite"
            );
        }
    }

    /// The restore runs again once the script half has booted.
    ///
    /// This is the desktop's ordering: the store is the interpreter's parameter file, and
    /// `python/` only joins `sys.path` inside the script half's `bootstrap`, so a registry
    /// read at composition time finds neither the mods' providers nor a readable store.
    /// Restoring only there meant the choice was written on every switch and never read
    /// back: *Axis Cross (JS)* was gone after every restart.
    #[test]
    fn a_stored_provider_is_restored_when_the_script_half_boots() {
        let log = Arc::new(Recorded::default());
        let settings = MemorySettings::default();
        settings
            .set(
                PROVIDER_GROUP,
                "axis",
                SettingValue::String("js".to_string()),
            )
            .unwrap();
        let mut backend = DocumentBackend::new()
            .with_script_host(Box::new(SwitchHost::unbooted(log.clone())))
            .with_settings_backend(Box::new(settings));
        assert!(
            log.providers.lock().unwrap().is_empty(),
            "nothing is registered to switch before the boot"
        );

        backend.bootstrap().expect("the script half boots");
        assert_eq!(
            log.providers.lock().unwrap().as_slice(),
            ["js"],
            "the stored choice is applied once the registry exists"
        );
        let view = backend
            .appearance_view()
            .expect("the presentation state answers")
            .view
            .expect("it carries a request");
        assert_eq!(
            view.axis.and_then(|axis| axis.overlay),
            Some(true),
            "and its claim rides the request the shell applies"
        );
    }

    #[test]
    fn stored_settings_are_applied_at_boot_and_written_back() {
        let settings = MemorySettings::default();
        settings
            .set(grid_settings::GROUP, "enabled", true.into())
            .unwrap();
        settings
            .set(grid_settings::GROUP, "minor", 20.0.into())
            .unwrap();
        settings
            .set(grid_settings::GROUP, "color", "#f87171".into())
            .unwrap();
        settings
            .set(appearance_settings::AXIS_GROUP, "length", 400.0.into())
            .unwrap();
        settings
            .set(appearance_settings::AXIS_GROUP, "color_x", "#f08080".into())
            .unwrap();
        settings
            .set(appearance_settings::GIZMO_GROUP, "size", 120.0.into())
            .unwrap();

        // The shell reads the presentation state before it mirrors anything back, so
        // the stored values have to be in `State.view` at install — a request answered
        // by `appearance_view` alone would arrive too late and be overwritten.
        let mut expected = ShellViewState::default();
        expected
            .apply(&appearance_settings::request(&settings))
            .unwrap();

        let backend = DocumentBackend::new().with_settings_backend(Box::new(settings));
        let view = backend.state.borrow().view.clone();
        assert!(view.grid, "the stored toggle hydrated at install");
        assert_eq!(view.grid_minor, 20.0);
        assert_eq!(view.grid_color, expected.grid_color);
        assert_eq!(view.axis.length, 400.0);
        assert_eq!(view.gizmo.size, 120.0);

        let mut next = ShellViewState::default();
        next.grid = false;
        next.axis.length = 300.0;
        next.gizmo.size = 130.0;
        backend.set_view_state(&next).unwrap();
        let stored = backend.state.borrow();
        assert_eq!(
            stored
                .settings
                .get(grid_settings::GROUP, "enabled", SettingKind::Bool),
            Some(SettingValue::Bool(false)),
            "the applied grid is written back under the card's key"
        );
        assert_eq!(
            stored.settings.get(
                appearance_settings::AXIS_GROUP,
                "length",
                SettingKind::Float
            ),
            Some(SettingValue::Float(300.0))
        );
        assert_eq!(
            stored
                .settings
                .get(appearance_settings::GIZMO_GROUP, "size", SettingKind::Float),
            Some(SettingValue::Float(130.0))
        );
    }

    #[test]
    fn an_edit_announces_one_edited_and_one_recomputed() {
        let (mut backend, log) = backend_with_script();

        let set = backend.set_property("Box", "Length", "7").unwrap();
        assert!(set.ok, "{}", set.error);
        let events = take_events(&log);
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0].id, DocumentEvent::EDITED);
        assert_eq!(events[0].payload["transaction"], "Set property");
        // One property write, one touched object — and the edit names it, not the
        // whole document.
        assert_eq!(events[0].payload["objects"], serde_json::json!(["Box"]));
        assert_eq!(events[1].id, DocumentEvent::RECOMPUTED);
        // The box executes, and the fillet that depends on it follows along.
        assert_eq!(
            events[1].payload["objects"],
            serde_json::json!(["Box", "Fillet"])
        );
    }

    #[test]
    fn a_refused_edit_announces_nothing() {
        let (mut backend, log) = backend_with_script();

        let unknown = backend.set_property("Box", "Nope", "7").unwrap();
        assert!(!unknown.ok);
        let bad_value = backend.set_property("Box", "Length", "banana").unwrap();
        assert!(!bad_value.ok);
        // A refusal never opened a transaction, so neither event fires.
        assert!(take_events(&log).is_empty());
    }

    #[test]
    fn an_undo_announces_one_pair_naming_what_recomputed() {
        let (mut backend, log) = backend_with_script();
        assert!(backend.set_property("Box", "Length", "7").unwrap().ok);
        take_events(&log);

        let undo = backend.run_command(UNDO).unwrap();
        assert!(undo.ok, "{}", undo.error);
        let events = take_events(&log);
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0].id, DocumentEvent::EDITED);
        assert_eq!(events[0].payload["transaction"], "Set property");
        assert_eq!(events[1].id, DocumentEvent::RECOMPUTED);
        let executed = events[1].payload["objects"].as_array().unwrap();
        assert!(executed.iter().any(|name| name == "Box"), "{executed:?}");
        // The history returns only a flag, so the executed set is the touched set.
        assert_eq!(events[0].payload["objects"], events[1].payload["objects"]);
    }

    #[test]
    fn a_typed_move_announces_one_pair() {
        let (mut backend, log) = backend_with_script();
        backend
            .set_selection(&[SelectionItem::with_elements("Box", Vec::new())])
            .unwrap();
        take_events(&log);

        let token = backend
            .run_command(catalog::MOVE)
            .unwrap()
            .token
            .expect("App_Move mints a token");
        let moved = backend
            .dialog_accept(&token, &serde_json::json!({ "dx": 1.0 }))
            .unwrap();
        assert!(moved.ok, "{}", moved.error);

        let events = take_events(&log);
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0].id, DocumentEvent::EDITED);
        assert_eq!(events[0].payload["transaction"], "Move");
        assert_eq!(events[0].payload["objects"], serde_json::json!(["Box"]));
        assert_eq!(events[1].id, DocumentEvent::RECOMPUTED);
        // The session boundary comes last, with the delta that was applied.
        assert_eq!(events[2].id, DocumentEvent::TRANSFORM_COMMITTED);
        assert_eq!(events[2].payload["objects"], serde_json::json!(["Box"]));
        assert_eq!(
            events[2].payload["values"],
            serde_json::json!([1.0, 0.0, 0.0])
        );
    }

    #[test]
    fn a_selection_change_is_announced_as_a_mod_event() {
        let (backend, log) = backend_with_script();

        backend
            .set_selection(&[SelectionItem::with_elements(
                "Box",
                vec!["Face6".to_string()],
            )])
            .unwrap();

        let events = take_events(&log);
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].id, DocumentEvent::SELECTION_CHANGED);
        assert_eq!(events[0].payload["selection"][0]["object"], "Box");
        assert_eq!(
            events[0].payload["selection"][0]["elements"],
            serde_json::json!(["Face6"])
        );
    }

    #[test]
    fn selection_requests_drain_from_the_script() {
        let (mut backend, log) = backend_with_script();
        log.requests.lock().unwrap().push(SelectionRequest {
            op: "add".to_string(),
            object: "Box".to_string(),
            elements: Vec::new(),
            points: Vec::new(),
        });
        let drained = backend.take_selection_requests().unwrap();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].object, "Box");
        // Drained means drained: the second call is empty.
        assert!(backend.take_selection_requests().unwrap().is_empty());
    }

    #[test]
    fn the_provider_and_gpu_hooks_ask_the_script_first() {
        let (mut backend, _) = backend_with_script();
        assert_eq!(backend.grid_summary().unwrap().feature, "grid");
        assert_eq!(
            backend.grid_summary().unwrap().backend.as_deref(),
            Some("scripted"),
            "a summary that names a provider answers first"
        );
        assert_eq!(
            backend.axis_summary().unwrap().backend.as_deref(),
            Some("scripted")
        );
        // The script's grid feature stays the script's, and the axis — which it did not
        // register — is the document half's. Per feature, like `Settings/*`.
        let features = backend.provider_features().unwrap();
        let names: Vec<(&str, &str)> = features
            .iter()
            .map(|feature| {
                (
                    feature.feature.as_str(),
                    feature.providers[0].backend.as_str(),
                )
            })
            .collect();
        assert_eq!(names, [("grid", "scripted"), ("axis", "ferrocad")]);
        assert_eq!(
            backend.provider_skin("grid").unwrap().as_deref(),
            Some("// scripted wgsl")
        );
        assert_eq!(
            backend.set_provider("grid", "scripted").unwrap().status,
            "grid: scripted"
        );
        assert_eq!(
            backend.refresh_providers("grid").unwrap().status,
            "grid refreshed"
        );
        // A feature the script disclaims falls through to the backend's default.
        assert!(
            backend
                .set_provider("axis", "anything")
                .unwrap()
                .status
                .is_empty()
        );
        assert_eq!(backend.gpu_adapter().unwrap(), "high");
        assert!(backend.set_gpu_adapter("high").unwrap().ok);
        assert!(!backend.set_gpu_adapter("low").unwrap().ok);
        assert_eq!(
            backend
                .manipulator_specs("Box", Some("Edge1"))
                .unwrap()
                .len(),
            1
        );
        assert!(backend.manipulator_specs("Box", None).unwrap().is_empty());
        assert_eq!(
            backend.appearance_view().unwrap().status,
            "scripted appearance"
        );
    }

    #[test]
    fn a_scripted_dialog_is_accepted_and_cancelled() {
        let (mut backend, _) = backend_with_script();
        let accepted = backend
            .dialog_accept(DIALOG, &serde_json::json!({ "r": 2.0 }))
            .unwrap();
        assert!(accepted.ok);
        assert!(accepted.status.starts_with("accepted"));
        assert!(backend.dialog_cancel(DIALOG).unwrap().ok);
        // A token neither half knows is still refused with the backend's message.
        let unknown = backend
            .dialog_accept("nobody-owns-this", &serde_json::json!({}))
            .unwrap();
        assert!(!unknown.ok);
        assert!(unknown.error.contains("not a dialog this build opened"));
    }

    #[test]
    fn the_half_that_minted_a_token_spends_it() {
        let (mut backend, log) = backend_with_script();
        backend
            .set_selection(&[SelectionItem::with_elements("Box", Vec::new())])
            .unwrap();
        let token = backend
            .run_command(catalog::MOVE)
            .unwrap()
            .token
            .expect("App_Move mints a token");
        assert!(
            backend
                .dialog_accept(&token, &serde_json::json!({ "dx": 1.0 }))
                .unwrap()
                .ok
        );
        assert!(
            log.dialogs.lock().unwrap().is_empty(),
            "a move token is the document half's to spend, not the script's"
        );

        // The other direction: the script's token is never read as a move token.
        assert!(
            backend
                .dialog_accept(DIALOG, &serde_json::json!({ "r": 2.0 }))
                .unwrap()
                .ok
        );
        assert_eq!(*log.dialogs.lock().unwrap(), vec![DIALOG.to_string()]);
    }

    #[test]
    fn a_script_that_disclaims_the_transform_keeps_the_document_arm() {
        let (mut backend, log) = backend_with_script();
        let mut commit = InteractionCommit::new(TRANSFORM_ID, 0, "apply");
        commit.values = vec![
            1.0, 0.0, 0.0, 10.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let applied = backend.apply_interaction(&commit, "Box").unwrap();
        assert!(applied.ok, "{}", applied.error);
        assert!(
            log.interactions.lock().unwrap().is_empty(),
            "no provider claims the shared transform"
        );
        let events = take_events(&log);
        assert_eq!(events[0].payload["transaction"], "Transform");
    }

    #[test]
    fn a_script_provider_owns_the_manipulator_it_registers_for() {
        let (mut backend, log) = backend_with_script();
        let commit = InteractionCommit::new(SCRIPTED, 0, "apply");
        let applied = backend.apply_interaction(&commit, "Box").unwrap();
        assert!(applied.ok, "{}", applied.error);
        assert_eq!(*log.interactions.lock().unwrap(), vec!["Box".to_string()]);
        assert!(
            take_events(&log).is_empty(),
            "the document arm did not run for an id the script owns"
        );
    }

    #[test]
    fn a_scripted_console_line_reaches_the_interpreter() {
        // The document half has no interpreter of its own, so an installed host must
        // answer — otherwise `?js=1` would regress to "no Python interpreter".
        let (backend, _) = backend_with_script();
        assert_eq!(backend.evaluate("1 + 1").unwrap().output, "ran 1 + 1");
    }

    /// The registry a build with no script half reports: the two providers that exist.
    ///
    /// The document half draws both from the presentation state, so it is the provider —
    /// listing nothing here is what made the browser's Dev Tools say there were none.
    #[test]
    fn without_a_script_the_registry_names_the_document_halfs_providers() {
        let backend = DocumentBackend::new();
        let features = backend.provider_features().unwrap();
        let names: Vec<&str> = features
            .iter()
            .map(|feature| feature.feature.as_str())
            .collect();
        assert_eq!(names, ["grid", "axis"], "no gizmo: no card, no summary");
        for feature in &features {
            assert_eq!(
                feature.providers.len(),
                1,
                "nothing else to switch to: {feature:?}"
            );
            let provider = &feature.providers[0];
            assert_eq!(provider.backend, "ferrocad");
            assert_eq!(provider.label, "FerroCAD (native)");
            assert!(provider.active, "one provider, and it is the drawn one");
        }
        // The grid's row is the built-in that opens its card; the axis has no built-in.
        assert_eq!(
            features[0].providers[0].command.as_deref(),
            Some(catalog::VIEW_GRID_SETTINGS)
        );
        assert_eq!(features[1].providers[0].command.as_deref(), None);
    }

    /// The axis popover's fallback: no script half still means the viewport draws the
    /// native triad, so the summary names it instead of answering "none" beside a visible
    /// axis cross. Same rule as the grid card's provider.
    #[test]
    fn without_a_script_the_axis_summary_names_the_native_provider() {
        let backend = DocumentBackend::new();
        let summary = backend.axis_summary().unwrap();
        assert_eq!(summary.feature, "axis");
        assert_eq!(summary.backend.as_deref(), Some("ferrocad"));
        assert_eq!(summary.label.as_deref(), Some("FerroCAD (native)"));
        assert_eq!(summary.length.as_deref(), Some("80 px"));
        assert_eq!(summary.width.as_deref(), Some("1.5 px"));
        assert!(
            summary.providers.is_empty(),
            "one provider, nothing to switch"
        );
    }

    /// A script half whose registry is empty must not take the native provider's name
    /// away: CPython without a provider mod and the wasm Python half both answer the
    /// closed empty summary, while the document half is what draws the ground.
    #[test]
    fn an_empty_script_summary_defers_to_the_document_halfs_provider() {
        /// A script half with no registered provider: the closed empty summaries.
        struct EmptyProviders;

        impl ScriptHost for EmptyProviders {
            fn evaluate(&self, code: &str) -> Result<EvalResult, String> {
                Ok(EvalResult {
                    ok: true,
                    output: format!("ran {code}"),
                })
            }

            fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
                Ok(WorkbenchReport::default())
            }

            fn tool(&self, name: &str) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
                Err(format!("no tool {name}"))
            }

            fn tool_command(&self, _name: &str, _verb: &str) -> bool {
                false
            }

            fn inventor_scene(&self) -> Result<Scene, String> {
                Ok(Scene::default())
            }

            fn event_listener(&self) -> Box<dyn EventListener> {
                Box::new(NoopListener)
            }

            fn grid_summary(&self) -> Option<GridSummary> {
                Some(GridSummary {
                    feature: "grid".to_string(),
                    ..Default::default()
                })
            }

            fn axis_summary(&self) -> Option<AxisSummary> {
                Some(AxisSummary {
                    feature: "axis".to_string(),
                    ..Default::default()
                })
            }
        }

        let backend = DocumentBackend::new().with_script_host(Box::new(EmptyProviders));
        let grid = backend.grid_summary().unwrap();
        assert_eq!(grid.backend.as_deref(), Some("ferrocad"));
        assert_eq!(grid.label.as_deref(), Some("FerroCAD (native)"));
        assert_eq!(grid.spacing.as_deref(), Some("10 mm"));
        let axis = backend.axis_summary().unwrap();
        assert_eq!(axis.backend.as_deref(), Some("ferrocad"));
        assert_eq!(axis.length.as_deref(), Some("80 px"));
    }

    /// The grid settings command a build with no script half answers by naming the node,
    /// and the card it opens is the document half's (B13).
    #[test]
    fn the_grid_settings_command_selects_the_card_with_no_interpreter() {
        let mut backend = DocumentBackend::new();
        let commands = backend.commands().unwrap();
        let row = commands
            .iter()
            .find(|command| command.id == catalog::VIEW_GRID_SETTINGS)
            .expect("the catalogue lists the grid's settings");
        assert_eq!(row.surface(), ferrocad_shell_api::commands::Surface::Grid);
        assert!(row.enabled, "the card is reachable in every build");
        assert!(!row.checked, "it opens a card, it does not toggle");

        let outcome = backend
            .run_command(catalog::VIEW_GRID_SETTINGS)
            .expect("the verb answers");
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(
            outcome.select.as_deref(),
            Some(grid_settings::node_name().as_str()),
            "the directive names the tree's own node"
        );
        // What the shell does with it: the node resolves to this half's rows.
        assert!(
            !backend
                .properties(&grid_settings::node_name())
                .unwrap()
                .is_empty(),
            "selecting it opens a card with rows"
        );
    }

    /// A script half that implements the id answers first: the desktop's app script
    /// decides between the card and its headless modal (B13b).
    #[test]
    fn a_script_that_implements_the_grid_settings_verb_answers_first() {
        let mut backend = DocumentBackend::new().with_script_host(Box::new(GridSettingsHost));
        let outcome = backend
            .run_command(catalog::VIEW_GRID_SETTINGS)
            .expect("the verb answers");
        assert_eq!(outcome.status, "from the script", "the script ran");
        assert_eq!(outcome.select, None, "not the document half's directive");
    }

    /// Answers only the grid's settings verb, like a Gui app whose own command owns it.
    struct GridSettingsHost;

    impl ScriptHost for GridSettingsHost {
        fn evaluate(&self, _code: &str) -> Result<EvalResult, String> {
            Err("no console".to_string())
        }

        fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
            Ok(WorkbenchReport::default())
        }

        fn tool(&self, name: &str) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
            Err(format!("no tool {name}"))
        }

        fn tool_command(&self, _name: &str, _verb: &str) -> bool {
            false
        }

        fn inventor_scene(&self) -> Result<Scene, String> {
            Ok(Scene::default())
        }

        fn event_listener(&self) -> Box<dyn EventListener> {
            Box::new(NoopListener)
        }

        fn run_command(&self, id: &str) -> Option<CommandOutcome> {
            (id == catalog::VIEW_GRID_SETTINGS).then(|| CommandOutcome {
                ok: true,
                status: "from the script".to_string(),
                ..Default::default()
            })
        }
    }

    #[test]
    fn without_a_script_the_document_answers_alone() {
        let mut backend = DocumentBackend::new();
        let tree = backend.model_tree().unwrap();
        // The document, plus the grid card: the shell's presentation state needs no
        // interpreter to be configured, and `?runtime=plain` has no other source.
        assert_eq!(tree.len(), 2, "{tree:?}");
        let settings = tree
            .iter()
            .find(|node| node.name == grid_settings::SETTINGS_ROOT)
            .expect("the grid card's root");
        assert!(
            settings
                .objects
                .iter()
                .any(|object| grid_settings::is_grid_node(&object.name)),
            "one grid child: {settings:?}"
        );
        let rows = backend.properties(SETTINGS_GRID).unwrap();
        assert!(
            rows.iter().any(|row| row.name == "minor"),
            "the rows are the mirrored view state: {rows:?}"
        );
        assert_eq!(backend.gpu_adapter().unwrap(), "auto");
        assert!(backend.take_selection_requests().unwrap().is_empty());
        let unknown = backend
            .dialog_accept("nobody-owns-this", &serde_json::json!({}))
            .unwrap();
        assert!(!unknown.ok);
        assert!(!backend.evaluate("1 + 1").unwrap().ok);
    }

    /// The token table is a card in the tree: read-only, and a write names the row that
    /// owns the ink instead of refusing into a dead end.
    #[test]
    fn the_theme_card_lists_the_tokens_and_refuses_a_write() {
        let mut backend = DocumentBackend::new();
        let tree = backend.model_tree().unwrap();
        let settings = tree
            .iter()
            .find(|node| node.name == grid_settings::SETTINGS_ROOT)
            .expect("the settings root");
        assert!(
            settings
                .objects
                .iter()
                .any(|object| theme_settings::is_node(&object.name)),
            "the theme rides with the settings: {settings:?}"
        );

        let rows = backend.properties(theme_settings::NODE).unwrap();
        assert!(!rows.is_empty(), "the token rows: {rows:?}");
        assert!(
            rows.iter()
                .all(|row| !row.editable && row.command.is_none()),
            "every token row is read-only: {rows:?}"
        );
        let grid = rows
            .iter()
            .find(|row| row.name == "GRID_INK")
            .expect("the grid ink");
        assert_eq!(grid.value, "#94a3b8");
        assert_eq!(grid.status, "grid + axis default");

        let refused = backend
            .set_property(theme_settings::NODE, "GRID_INK", "#000000")
            .unwrap();
        assert!(!refused.ok);
        assert!(
            refused.error.contains("Settings/Grid.color"),
            "the refusal names the row that owns the ink: {}",
            refused.error
        );
        // The theme check runs first but claims only its own node: the grid card still
        // answers its rows.
        let grid_rows = backend.properties(SETTINGS_GRID).unwrap();
        assert!(grid_rows.iter().any(|row| row.name == "minor"));
    }

    /// The grid card's writes are presentation requests: the document half does not
    /// mutate the state itself, because the shell owns it and pushes it back.
    #[test]
    fn a_grid_row_write_asks_the_shell_for_the_change() {
        let mut backend = DocumentBackend::new();
        let before = backend.properties(SETTINGS_GRID).unwrap();
        assert_eq!(
            before
                .iter()
                .find(|row| row.name == "enabled")
                .map(|row| row.value.as_str()),
            Some("False"),
            "the default state has the grid off"
        );

        let result = backend
            .set_property(SETTINGS_GRID, "enabled", "true")
            .unwrap();
        assert!(result.ok, "{result:?}");
        let request = result.view.expect("the edit asks for a repaint");
        assert_eq!(request.grid, Some(true));

        // Unapplied, because the shell has not mirrored the new state back yet.
        let after = backend.properties(SETTINGS_GRID).unwrap();
        assert_eq!(
            after
                .iter()
                .find(|row| row.name == "enabled")
                .map(|row| row.value.as_str()),
            Some("False")
        );

        // What the shell's `apply_view` does next.
        let mut view = ShellViewState::default();
        view.apply(&request).unwrap();
        backend.set_view_state(&view).unwrap();
        let applied = backend.properties(SETTINGS_GRID).unwrap();
        assert_eq!(
            applied
                .iter()
                .find(|row| row.name == "enabled")
                .map(|row| row.value.as_str()),
            Some("True")
        );
    }

    /// A settings feature the script lists is the script's: the document half must not
    /// add a second node for it, and its rows are the script's.
    #[test]
    fn a_script_listed_settings_feature_is_not_duplicated() {
        let backend = backend_with_script().0;
        let tree = backend.model_tree().unwrap();
        let roots = tree
            .iter()
            .filter(|node| grid_settings::owns(&node.name))
            .count();
        assert_eq!(roots, 1, "one settings namespace: {tree:?}");
        let rows = backend.properties(SETTINGS_GRID).unwrap();
        assert!(
            rows.iter().any(|row| row.name == "Spacing"),
            "the script answers for the node it listed: {rows:?}"
        );
    }

    /// The registry is process-wide, so the shared tests take turns and start empty.
    static REGISTRY: Mutex<()> = Mutex::new(());

    /// Serialise a shared-registry test and hand it an empty registry.
    fn clear_registry() -> std::sync::MutexGuard<'static, ()> {
        let guard = REGISTRY.lock().unwrap_or_else(|error| error.into_inner());
        let names = registry().names();
        let mut application = registry();
        for name in names {
            application.close_document(&name);
        }
        drop(application);
        guard
    }

    /// A shared-registry backend that has booted.
    ///
    /// Nothing is built before `bootstrap()`, so a shared test starts with the run.
    fn shared() -> DocumentBackend {
        let mut backend = DocumentBackend::from_shared_registry();
        backend.bootstrap().expect("boot the sample");
        backend
    }

    #[test]
    fn an_empty_registry_gets_the_sample() {
        let _serial = clear_registry();
        let mut backend = DocumentBackend::from_shared_registry();
        // Constructing the backend builds nothing: a script half boots *after* the
        // constructor runs, and a sample document sitting in front of the one it
        // creates is exactly the drift the merge exists to end.
        assert!(registry().is_empty(), "the constructor builds nothing");
        assert!(documents(&backend).is_empty(), "no document yet");

        assert_eq!(backend.bootstrap().unwrap().document, DOCUMENT);
        assert_eq!(registry().active(), Some(DOCUMENT));
        let tree = documents(&backend);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, DOCUMENT);
        // The kernel-free engine's sample is an empty document: a build with no
        // geometry kernel still boots a document, it just has nothing to draw.
        assert!(tree[0].objects.is_empty(), "{tree:?}");
    }

    #[test]
    fn a_host_that_boots_supplies_the_document() {
        let _serial = clear_registry();

        /// The script half in this test: it starts "the interpreter" and creates its
        /// document, then reports it.
        struct Boots;

        impl ScriptHost for Boots {
            fn evaluate(&self, _code: &str) -> Result<EvalResult, String> {
                Err("no interpreter".to_string())
            }
            fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
                Ok(WorkbenchReport::default())
            }
            fn tool(&self, name: &str) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
                Err(format!("no tool {name}"))
            }
            fn tool_command(&self, _name: &str, _verb: &str) -> bool {
                false
            }
            fn inventor_scene(&self) -> Result<Scene, String> {
                Ok(Scene::default())
            }
            fn event_listener(&self) -> Box<dyn EventListener> {
                Box::new(NoopListener)
            }

            fn bootstrap(&self) -> Result<Option<Bootstrap>, String> {
                let mut document = Document::new();
                document.add_object("FromHost", "App::FeaturePython");
                registry().insert_document("FromHost", document);
                Ok(Some(Bootstrap {
                    version: "9.9".to_string(),
                    backend: "script".to_string(),
                    document: "FromHost".to_string(),
                }))
            }
        }

        let mut backend = DocumentBackend::from_shared_registry().with_script_host(Box::new(Boots));
        let boot = backend.bootstrap().unwrap();
        assert_eq!(boot.backend, "script");
        assert_eq!(boot.document, "FromHost");
        // The sample never appeared: the registry holds exactly the script's document,
        // because the fallback is built only after the host declines.
        assert_eq!(registry().names(), vec!["FromHost".to_string()]);
        let tree = documents(&backend);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "FromHost");
    }

    #[test]
    fn an_existing_document_is_used_as_it_is() {
        let _serial = clear_registry();
        // The `python::bootstrap()` case: the interpreter made the document and the
        // shell must display *that* one, not build a sample beside it.
        {
            let mut document = Document::new();
            document.add_object("Imported", "App::FeaturePython");
            registry().insert_document("FromPython", document);
        }
        let mut backend = DocumentBackend::from_shared_registry();
        assert_eq!(backend.bootstrap().unwrap().document, "FromPython");
        let tree = documents(&backend);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "FromPython");
        assert!(
            tree[0]
                .objects
                .iter()
                .any(|object| object.name == "Imported")
        );
        assert!(!tree[0].objects.iter().any(|object| object.name == "Box"));
    }

    #[test]
    fn opening_a_document_registers_and_activates_it() {
        let _serial = clear_registry();
        // A file written by one backend and opened by another: the same path the
        // browser host takes with bytes from its picker.
        let bytes = {
            let source = DocumentBackend::new();
            // A document with content, so the re-open proves the tree came from the
            // file rather than from an empty sample.
            source
                .edit(|_, document| {
                    document.add_object("Imported", "App::FeaturePython");
                    Ok(((), None))
                })
                .unwrap();
            source.save_document().unwrap()
        };
        let mut backend = shared();
        let opened = backend.open_document("Opened", &bytes).unwrap();
        assert_eq!(opened.document, "Opened");
        // `FreeCAD.ActiveDocument` is the file the shell just opened.
        assert_eq!(registry().active(), Some("Opened"));
        assert!(registry().contains("Opened"));
        let tree = backend.model_tree().unwrap();
        assert_eq!(tree[0].name, "Opened");
        assert!(!tree[0].objects.is_empty());
    }

    #[test]
    fn reopening_a_name_keeps_the_registry_handle() {
        let _serial = clear_registry();
        let bytes = {
            let source = DocumentBackend::new();
            source.save_document().unwrap()
        };
        let mut backend = shared();
        let before = registry().get(DOCUMENT).unwrap();
        let name = backend.open_document(DOCUMENT, &bytes).unwrap().document;
        assert_eq!(name, DOCUMENT);
        let after = registry().get(DOCUMENT).unwrap();
        // Replacing the contents inside the same handle is what keeps a `PyDocument`
        // wrapper (and anything else holding the document) valid across a re-open.
        assert!(Arc::ptr_eq(&before, &after));
    }

    #[test]
    fn with_no_active_document_reads_are_empty_and_writes_refused() {
        let _serial = clear_registry();
        let mut backend = shared();
        {
            let mut application = registry();
            let name = application.active().unwrap().to_string();
            application.close_document(&name);
        }
        // A shell with every document closed shows no documents, not an error.
        assert!(documents(&backend).is_empty());
        assert!(backend.stage_meshes().unwrap().is_empty());
        assert!(backend.properties("Box").unwrap().is_empty());
        // An edit with nothing to edit is a failure, and says so.
        assert!(backend.save_document().is_err());
        assert!(backend.set_property("Box", "Length", "7").is_err());
        assert!(backend.set_visibility("Box", None).is_err());
    }

}
