//! The Python script half of [`ScriptHost`], over any [`PythonRuntime`].
//!
//! This is the whole seam in one place. Every method either crosses into the shell
//! module (`python/ferrocad_shell/__init__.py`, the same source in both interpreters) or
//! hands off to the one engine hook [`PythonRuntime`] declares for it. A capability the
//! facade does not implement is asked nothing — see [`Contract`] — and the document half
//! answers, which is what a build with no script half does anyway.
//!
//! The five merged methods of `DocumentBackend` (`model_tree`, `properties`,
//! `set_property`, `dialog_accept`, `dialog_cancel`) are deliberately *not* implemented
//! as `AppBackend` calls here. The document half owns them and asks this half only for
//! the part it cannot answer, through
//! [`extra_tree_nodes`](ScriptHost::extra_tree_nodes),
//! [`extra_properties`](ScriptHost::extra_properties) and
//! [`set_extra_property`](ScriptHost::set_extra_property).

use std::collections::BTreeMap;

use ferrocad_inventor::{EventListener, Scene};
use ferrocad_shell_api::DocumentGrant;
use ferrocad_shell_api::app::ScriptHost;
use ferrocad_shell_api::catalog;
use ferrocad_shell_api::commands::{CommandInfo, CommandOutcome};
use ferrocad_shell_api::display::StageMesh;
use ferrocad_shell_api::events::DocumentEvent;
use ferrocad_shell_api::selection::SelectionItem;
use ferrocad_shell_api::settings::SettingValue;
use ferrocad_shell_api::types::{
    ApplyResult, AxisSummary, Bootstrap, DocumentNode, EvalResult, GpuPreferenceOutcome,
    GridSummary, ManipulatorProbe, OpenedDocument, PropRow, ProviderFeature, ProviderSkin,
    SampleInfo, SelectionRequest, SetResult, WorkbenchReport,
};
use ferrocad_shell_api::view::ViewState;
use ferrocad_stage::{InteractionCommit, Tool};
use ferrocad_types::Vector3;
use serde::{Deserialize, Serialize};

use crate::runtime::PythonRuntime;

/// The synthetic root the app script puts above the documents in the model tree.
///
/// Its children are one `Settings/<Feature>` node per registered provider feature. It is
/// not a document: nothing about it is in `ferrocad_core`.
const SETTINGS_ROOT: &str = "Settings";

/// A [`ScriptHost`] over one interpreter.
///
/// The interpreter, its facade and the document registry are the runtime's; this type is
/// the seam over them. Every method is a synchronous call into the runtime.
#[derive(Debug, Default, Clone, Copy)]
pub struct PythonHost<R> {
    runtime: R,
}

impl<R> PythonHost<R> {
    /// A host over `runtime`.
    pub const fn new(runtime: R) -> Self {
        Self { runtime }
    }

    /// The interpreter this host speaks to.
    pub fn runtime(&self) -> &R {
        &self.runtime
    }
}

impl<R: PythonRuntime> PythonHost<R> {
    /// Call a shell function with positional string arguments, returning its raw answer.
    pub fn call(&self, function: &str, args: &[&str]) -> Result<String, String> {
        self.runtime.call(function, args)
    }

    /// Call a shell function and decode its JSON answer.
    ///
    /// The error text is the one the runtime produced (a traceback for an exception, the
    /// serde error for a malformed answer). The shell shows it; the caller decides
    /// whether a failure means "not mine" or a refusal.
    pub fn json<T: for<'de> Deserialize<'de>>(
        &self,
        function: &str,
        args: &[&str],
    ) -> Result<T, String> {
        let raw = self.runtime.call(function, args)?;
        serde_json::from_str(&raw).map_err(|error| error.to_string())
    }

    /// Whether the registry has rows for `object`.
    ///
    /// A `Settings/<Feature>` node exists only once a provider registered that feature,
    /// and the registry is what `properties` reads, so the rows are the ownership test
    /// rather than a second query into the registry. It costs one round-trip on a
    /// settings *edit* (user-paced), never on a frame.
    fn owns_settings_node(&self, object: &str) -> bool {
        !self
            .json::<Vec<PropRow>>("properties", &[object])
            .unwrap_or_default()
            .is_empty()
    }

    /// The rows the script's registry would show.
    ///
    /// Catalogue ids are included on purpose: the backend keeps the catalogue's metadata
    /// and takes this row's live `enabled`/`checked`, because `IsActive`/`IsChecked` are
    /// the Gui app's answers. Workbench commands (ids the catalogue does not list) are
    /// appended by the backend.
    fn command_rows(&self) -> Vec<CommandInfo> {
        self.json("commands", &[]).unwrap_or_default()
    }
}

/// The entry scripts a workbench may carry, in the order the loader runs them.
///
/// The same rule the filesystem loader applies (`load_workbenches` in
/// `python/ferrocad_shell`) and the packer's: a directory, or a pack's `files`, that
/// holds either of these is a workbench. Any other key is not an entry point and does
/// not run.
const PACK_SCRIPTS: [&str; 2] = ["Init.py", "InitGui.py"];

/// One workbench pack, as `tools/mods_pack.py` writes it.
///
/// `version` is deliberately not declared: the packer's format version is a
/// compatibility marker between the packer and a reader that has to evolve, and the
/// entries below are the whole contract a loader needs. A pack from a newer packer with
/// the same two keys loads here exactly as an older one does.
#[derive(Debug, Deserialize)]
struct Pack {
    name: String,
    files: BTreeMap<String, String>,
}

/// One entry of `load_workbench_sources`' payload.
///
/// No `path`: the loader defaults it to `<name>/<script>`, which is the only label a
/// fetched pack can honestly offer (it has no directory), and leaving it there keeps a
/// `mods/` tree and a pack naming the same traceback for the same script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct PackEntry {
    name: String,
    script: String,
    source: String,
}

/// Flatten a pack document into the loader's entry list, in a stable order.
///
/// `Init.py` then `InitGui.py`, whatever order the pack's `files` lists them in, and
/// every other key skipped — the packer does not write one, but a hand-written pack may
/// and a sibling module is not an entry point. An entry whose script the pack does not
/// carry is simply absent, so a one-script pack runs one script.
///
/// This is the only `Err` in the pack path: a pack that is not JSON, or that has no
/// `files` map, is malformed and named as such. The scripts inside it are executed by
/// `load_workbench_sources`, which *records* a raising one — a mod that raises must not
/// cost the mods around it.
fn pack_entries(pack: &str) -> Result<Vec<PackEntry>, String> {
    let pack: Pack = serde_json::from_str(pack).map_err(|error| format!("mod pack: {error}"))?;
    if pack.name.is_empty() {
        return Err("mod pack: `name` is empty".to_string());
    }
    Ok(PACK_SCRIPTS
        .iter()
        .filter_map(|script| {
            pack.files.get(*script).map(|source| PackEntry {
                name: pack.name.clone(),
                script: (*script).to_string(),
                source: source.clone(),
            })
        })
        .collect())
}

/// The pack's non-entry files, as `(name, [(relative path, text)])`.
///
/// `Init.py`/`InitGui.py` are the entries the loader runs; everything else the pack
/// carries is a file a mod may read, keyed the way `mods/<Name>/` keys it. Sorted, so a
/// host that installs them reports the same order every boot.
fn pack_files(pack: &str) -> Result<(String, Vec<(String, String)>), String> {
    let pack: Pack = serde_json::from_str(pack).map_err(|error| format!("mod pack: {error}"))?;
    if pack.name.is_empty() {
        return Err("mod pack: `name` is empty".to_string());
    }
    let files = pack
        .files
        .into_iter()
        .filter(|(key, _)| !PACK_SCRIPTS.contains(&key.as_str()))
        .collect();
    Ok((pack.name, files))
}

/// Whether `object` names something the script owns rather than the document.
///
/// The synthetic namespace is `Settings` and its `/`-separated children. A document
/// object's name never contains `/`, which is why the two cannot collide — the app
/// script's resolver relies on the same rule (`_settings_feature`).
fn settings_target(object: &str) -> bool {
    object == SETTINGS_ROOT || object.starts_with("Settings/")
}

/// The answer `add_datum_plane` reads back: the created object's name, or why not.
#[derive(Debug, Clone, Deserialize)]
struct DatumPlaneOutcome {
    ok: bool,
    #[serde(default)]
    object: String,
    #[serde(default)]
    error: String,
}

impl<R: PythonRuntime> ScriptHost for PythonHost<R> {
    fn evaluate(&self, code: &str) -> Result<EvalResult, String> {
        self.json("evaluate", &[code])
    }

    fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
        // A facade with no filesystem loaded nothing; say so without crossing into an
        // interpreter whose `load_workbenches` would raise.
        let Some(roots) = self.runtime.mods_roots() else {
            return Ok(WorkbenchReport::default());
        };
        let dirs: Vec<String> = roots
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let arg = serde_json::to_string(&dirs).map_err(|error| error.to_string())?;
        self.json("load_workbenches", &[&arg])
    }

    /// A fetched pack, flattened to the entries `load_workbench_sources` runs.
    ///
    /// The runtime check `load_workbenches` makes has no counterpart here: a pack is
    /// data, so the interpreter needs no filesystem to run it — that is the whole point
    /// of B19. Which interpreter answers is the runtime's business; both share the same
    /// shell module, so the report is the tree's report.
    fn load_workbench_pack(&self, pack: &str) -> Result<WorkbenchReport, String> {
        let entries = pack_entries(pack)?;
        // The mod's resources first: an `InitGui.py` may read one at import time (a
        // shader, a template), and the host that has no filesystem serves them from
        // this table. A pack with none is the common case and costs nothing.
        let (name, files) = pack_files(pack)?;
        if !files.is_empty() {
            self.runtime.install_pack_files(&name, &files)?;
        }
        let payload = serde_json::to_string(&entries).map_err(|error| error.to_string())?;
        self.json("load_workbench_sources", &[&payload])
    }

    fn tool(&self, name: &str) -> Result<Box<dyn Tool>, String> {
        self.runtime.tool(name)
    }

    fn tool_command(&self, name: &str, verb: &str) -> bool {
        self.runtime.tool_command(name, verb)
    }

    fn inventor_scene(&self) -> Result<Scene, String> {
        self.runtime.inventor_scene()
    }

    fn event_listener(&self) -> Box<dyn EventListener> {
        self.runtime.event_listener()
    }

    /// The app script's `bootstrap()`: it imports the entry module and creates the sample
    /// document in the shared registry.
    ///
    /// This is the whole point of the hook. `Shell::boot_with` asks for the boot report
    /// *before* it reads the model tree or loads a workbench, so the document has to exist
    /// by the time this returns.
    fn bootstrap(&self) -> Result<Option<Bootstrap>, String> {
        self.runtime.bootstrap()
    }

    /// `--open`: the app script opens the file and drops the sample it just made.
    fn open_startup_document(
        &self,
        boot: &mut Bootstrap,
    ) -> Result<Option<OpenedDocument>, String> {
        self.runtime.open_startup_document(boot)
    }

    /// The samples the app script registered for the shell's Samples pill.
    fn samples(&self) -> Result<Vec<SampleInfo>, String> {
        self.runtime.samples()
    }

    /// Build one registered sample in a new document and make it active.
    fn load_sample(&self, id: &str) -> Result<OpenedDocument, String> {
        self.runtime.load_sample(id)
    }

    /// The file formats this app accepts (`.FCStd`, the native `.ferrocad`, a `.py`
    /// startup script) are the script's to read.
    fn open_path(&self, path: &std::path::Path) -> Option<Result<OpenedDocument, String>> {
        self.runtime.open_path(path)
    }

    fn save_path(&self, path: &std::path::Path) -> Option<Result<(), String>> {
        self.runtime.save_path(path)
    }

    /// `FreeCAD.setActiveDocument`: the switch fires the Gui app's document listeners.
    fn activate_document(&self, name: &str) -> Option<Result<(), String>> {
        self.runtime.activate_document(name)
    }

    fn hello(&self) -> Result<Option<String>, String> {
        self.runtime.hello()
    }

    fn document_grant(&self) -> DocumentGrant {
        self.runtime.document_grant()
    }

    /// The edition's display provider: the display mode, datum planes' glass, and any
    /// object whose mesh is not its OCCT `Shape`.
    ///
    /// `have` is passed through to the app script, which skips the default Shape
    /// tessellator for those objects — that is what keeps a document sync from copying
    /// every triangle through the interpreter and back.
    fn stage_meshes(&self, have: &[&str]) -> Option<Result<Vec<StageMesh>, String>> {
        self.runtime.stage_meshes(have)
    }

    /// A workbench manipulator's commit (the Part edge arc, a height grip).
    ///
    /// `None` when no provider owns the commit, which sends it back to the document half
    /// — the generic `transform`/`apply` in a build with no edition mod. That is the
    /// documented opt-in: registering a provider for a manipulator id is how a mod takes
    /// it over.
    fn apply_interaction(&self, commit: &InteractionCommit, object: &str) -> Option<ApplyResult> {
        if !self.runtime.contract().interaction {
            return None;
        }
        let values = match serde_json::to_string(&commit.values) {
            Ok(values) => values,
            Err(error) => {
                return Some(ApplyResult {
                    ok: false,
                    error: error.to_string(),
                    failure: None,
                });
            }
        };
        let element = commit.element.clone().unwrap_or_default();
        // A creating commit may name the body it anchored on (a Box placed on a face
        // that fuses into it or pockets it). The script resolves names, never the
        // stage's entity id, so the host travels as the object name and element. An
        // empty string is "no host" — the same contract the other doors carry.
        let host = match commit.host.as_ref() {
            Some(host) => serde_json::json!({
                "object": host.object.clone().unwrap_or_default(),
                "element": host.element.clone().unwrap_or_default(),
            })
            .to_string(),
            None => String::new(),
        };
        match self.json::<Option<ApplyResult>>(
            "interaction",
            &[
                object,
                commit.manipulator.as_str(),
                commit.action.as_str(),
                &element,
                &values,
                &host,
            ],
        ) {
            Ok(result) => result,
            Err(error) => Some(ApplyResult {
                ok: false,
                error,
                failure: None,
            }),
        }
    }

    fn add_datum_plane(
        &self,
        origin: Vector3,
        u: Vector3,
        v: Vector3,
    ) -> Option<Result<String, String>> {
        // The same flag, two different owners: a manipulator provider is the shell
        // module's, but datum geometry is the edition's (`ferrocad_parametric`). A
        // half with no app script (the browser's) has the former and not the latter,
        // and must leave the answer to the document half instead of reporting a
        // missing attribute.
        if !self.runtime.contract().interaction || !self.runtime.has_function("add_datum_plane") {
            return None;
        }
        Some(self.datum_plane(origin, u, v))
    }

    /// Every row the registry would show, catalogue ids included; the backend
    /// reconciles them (see [`PythonHost::command_rows`]).
    fn commands(&self) -> Vec<CommandInfo> {
        if !self.runtime.contract().commands {
            return Vec::new();
        }
        self.command_rows()
    }

    /// Run a command this surface owns.
    ///
    /// A catalogue id is this host's only when [`catalog::executor`] says so; the document
    /// backend's own verbs (`App_Move`, `App_Undo`, …) must fall through rather than be
    /// refused by an interpreter that merely has a class registered for the same id. A
    /// workbench command (an id the catalogue does not list) is this host's when the
    /// registry lists it.
    fn run_command(&self, id: &str) -> Option<CommandOutcome> {
        if !self.runtime.contract().commands {
            return None;
        }
        let mine = catalog::executor(id) == catalog::Executor::Script
            || (catalog::find(id).is_none()
                && self.command_rows().iter().any(|command| command.id == id));
        if !mine {
            return None;
        }
        Some(
            self.json("run_command", &[id])
                .unwrap_or_else(|error| CommandOutcome {
                    ok: false,
                    error,
                    ..Default::default()
                }),
        )
    }

    /// Only the synthetic `Settings` root.
    ///
    /// The app script's `model_tree` answers for the whole application — the `Settings`
    /// root, then every open document. The document half already builds the documents, so
    /// passing those through would show each one twice.
    fn extra_tree_nodes(&self) -> Vec<DocumentNode> {
        if !self.runtime.contract().tree {
            return Vec::new();
        }
        self.json::<Vec<DocumentNode>>("model_tree", &[])
            .unwrap_or_default()
            .into_iter()
            .filter(|node| node.name == SETTINGS_ROOT)
            .collect()
    }

    /// The rows of a `Settings` node this surface actually has, and nothing else.
    ///
    /// `None` is what sends the node to the document half, which answers without a Python
    /// round-trip and without a second formatter that could disagree with
    /// `ferrocad_core::present`. A real document object is therefore never this host's,
    /// and neither is a `Settings/<Feature>` node with no rows: the registry only lists a
    /// feature a mod registered, so an empty answer means "nothing is registered here" —
    /// not "this surface owns an empty card". The document half fills in its grid card
    /// for exactly those builds, so the two halves never both claim one node.
    fn extra_properties(&self, object: &str) -> Option<Vec<PropRow>> {
        if !self.runtime.contract().settings || !settings_target(object) {
            return None;
        }
        let rows = self
            .json::<Vec<PropRow>>("properties", &[object])
            .unwrap_or_default();
        (!rows.is_empty()).then_some(rows)
    }

    /// Write a row of a card this surface has.
    ///
    /// The same test as [`extra_properties`](Self::extra_properties), so a node the card
    /// pane renders is one whose edits land here: a feature with no registered provider is
    /// the document half's, not a refusal from an interpreter that has never heard of it.
    fn set_extra_property(&self, object: &str, property: &str, value: &str) -> Option<SetResult> {
        if !self.runtime.contract().settings
            || !settings_target(object)
            || !self.owns_settings_node(object)
        {
            return None;
        }
        Some(
            self.json("set_property", &[object, property, value])
                .unwrap_or_else(|error| SetResult {
                    ok: false,
                    error,
                    view: None,
                }),
        )
    }

    fn on_selection_changed(&self, items: &[SelectionItem]) {
        // A notification: the shell has already applied it, so a registry that cannot
        // take it must not fail the click that caused it.
        if !self.runtime.contract().selection {
            return;
        }
        if let Err(error) = self.set_selection(items) {
            eprintln!("ferrocad: python selection mirror: {error}");
        }
    }

    fn take_selection_requests(&self) -> Vec<SelectionRequest> {
        if !self.runtime.contract().selection {
            return Vec::new();
        }
        self.json("take_selection_requests", &[])
            .unwrap_or_default()
    }

    fn on_view_state_changed(&self, state: &ViewState) {
        if !self.runtime.contract().view_state {
            return;
        }
        if let Err(error) = self.set_view_state(state) {
            eprintln!("ferrocad: python view state mirror: {error}");
        }
    }

    /// Deliver one host event to the mods subscribed through `FerroCAD.subscribe`.
    ///
    /// A notification, not a query: the host state is already consistent, so a façade
    /// that cannot take it must not fail the edit that caused it. The registry (and its
    /// "a raising handler is logged, the subscription stays" rule) is the façade's;
    /// this half only hands the event over.
    fn on_document_event(&self, event: &DocumentEvent) {
        if !self.runtime.contract().events {
            return;
        }
        let payload = serde_json::json!({ "id": event.id, "payload": event.payload }).to_string();
        if let Err(error) = self.json::<serde_json::Value>("_dispatch_event", &[&payload]) {
            eprintln!("ferrocad: python event dispatch: {error}");
        }
    }

    fn set_setting(&self, group: &str, name: &str, value: &SettingValue) {
        if !self.runtime.contract().settings {
            return;
        }
        let payload = serde_json::json!({ "group": group, "name": name, "value": value })
            .to_string();
        if let Err(error) = self.json::<serde_json::Value>("_seed_setting", &[&payload]) {
            eprintln!("ferrocad: python setting seed: {error}");
        }
    }

    fn appearance_view(&self) -> Option<CommandOutcome> {
        if !self.runtime.contract().view {
            return None;
        }
        self.json("appearance_view", &[]).ok()
    }

    fn grid_summary(&self) -> Option<GridSummary> {
        if !self.runtime.contract().view {
            return None;
        }
        self.json("grid_summary", &[]).ok()
    }

    fn axis_summary(&self) -> Option<AxisSummary> {
        if !self.runtime.contract().view {
            return None;
        }
        self.json("axis_summary", &[]).ok()
    }

    fn provider_features(&self) -> Vec<ProviderFeature> {
        if !self.runtime.contract().providers {
            return Vec::new();
        }
        self.json("provider_features", &[]).unwrap_or_default()
    }

    fn set_provider(&self, feature: &str, backend: &str) -> Option<CommandOutcome> {
        if !self.runtime.contract().providers {
            return None;
        }
        let payload = serde_json::json!({ "feature": feature, "backend": backend }).to_string();
        self.json("set_provider", &[&payload]).ok()
    }

    fn release_provider(&self, feature: &str) -> Option<CommandOutcome> {
        if !self.runtime.contract().providers {
            return None;
        }
        self.json("release_provider", &[feature]).ok()
    }

    fn refresh_providers(&self, feature: &str) -> Option<CommandOutcome> {
        if !self.runtime.contract().providers {
            return None;
        }
        self.json("refresh_providers", &[feature]).ok()
    }

    fn provider_skin(&self, feature: &str) -> Option<String> {
        if !self.runtime.contract().providers {
            return None;
        }
        let payload = serde_json::json!({ "feature": feature }).to_string();
        self.json::<ProviderSkin>("provider_skin", &[&payload])
            .ok()
            .and_then(|skin| skin.source)
    }

    fn manipulator_specs(
        &self,
        object: &str,
        element: Option<&str>,
    ) -> Option<Vec<serde_json::Value>> {
        if !self.runtime.contract().interaction {
            return None;
        }
        #[derive(Deserialize)]
        struct Envelope {
            #[serde(default)]
            specs: Vec<serde_json::Value>,
        }
        let payload = serde_json::json!({ "object": object, "element": element }).to_string();
        self.json::<Envelope>("manipulator_specs", &[&payload])
            .ok()
            .map(|envelope| envelope.specs)
    }

    /// The value range the workbench's kernel accepts for one manipulator.
    ///
    /// The script asks every `FerroCAD.register_manipulator_probe` and answers `null` when
    /// none owns the element — the same "no opinion" as this method's `None`, so the
    /// host keeps the range it derived from the stage.
    fn manipulator_probe(
        &self,
        object: &str,
        element: Option<&str>,
        manipulator: &str,
    ) -> Option<Result<Option<ManipulatorProbe>, String>> {
        if !self.runtime.contract().interaction {
            return None;
        }
        let payload = serde_json::json!({
            "object": object,
            "element": element,
            "manipulator": manipulator,
        })
        .to_string();
        Some(self.json::<Option<ManipulatorProbe>>("manipulator_probe", &[&payload]))
    }

    /// A dialog a workbench opened, by the token it handed the shell.
    ///
    /// The document backend answers its own Move token before asking here, so the two
    /// cannot spend each other's dialogs. A facade with no command registry has no
    /// dialogs either, which is why this rides on the `commands` group.
    fn dialog_accept(&self, token: &str, values: &serde_json::Value) -> Option<CommandOutcome> {
        if !self.runtime.contract().commands {
            return None;
        }
        let payload = serde_json::json!({ "token": token, "values": values }).to_string();
        self.json("dialog_accept", &[&payload]).ok()
    }

    fn dialog_cancel(&self, token: &str) -> Option<CommandOutcome> {
        if !self.runtime.contract().commands {
            return None;
        }
        self.json("dialog_cancel", &[token]).ok()
    }

    /// The Python facade mints every dialog token as `d{serial}` (`_register_dialog`).
    fn owns_dialog(&self, token: &str) -> bool {
        self.runtime.contract().commands && token.starts_with('d')
    }

    fn gpu_adapter(&self) -> Option<String> {
        if !self.runtime.contract().view {
            return None;
        }
        // The helper returns the stored value itself, not JSON.
        self.runtime.call("gpu_adapter", &[]).ok()
    }

    fn set_gpu_adapter(&self, value: &str) -> Option<GpuPreferenceOutcome> {
        if !self.runtime.contract().view {
            return None;
        }
        let payload = serde_json::json!({ "value": value }).to_string();
        self.json("set_gpu_adapter", &[&payload]).ok()
    }
}

impl<R: PythonRuntime> PythonHost<R> {
    /// Push the shell's selection into the facade (`FreeCADGui.Selection`).
    fn set_selection(&self, items: &[SelectionItem]) -> Result<(), String> {
        let payload = serde_json::to_string(items).map_err(|error| error.to_string())?;
        let _: serde_json::Value = self.json("set_selection", &[&payload])?;
        Ok(())
    }

    /// Mirror the shell's presentation state to `FerroCADGui.ViewState`.
    fn set_view_state(&self, state: &ViewState) -> Result<(), String> {
        let payload = serde_json::json!({
            "grid": state.grid,
            "axis_cross": state.axis.enabled,
            "projection": state.projection.as_str(),
            "grid_minor": state.grid_minor,
            "grid_major": state.grid_major,
            "grid_adaptive": state.grid_adaptive,
            "grid_minor_style": state.grid_minor_style.as_str(),
            "grid_major_width": state.grid_major_width,
            "grid_minor_width": state.grid_minor_width,
            "grid_radius": state.grid_radius,
        })
        .to_string();
        let _: serde_json::Value = self.json("set_view_state", &[&payload])?;
        Ok(())
    }

    /// Ask the entry module to create a selectable datum plane at `origin`/`u`/`v`.
    fn datum_plane(&self, origin: Vector3, u: Vector3, v: Vector3) -> Result<String, String> {
        let payload = serde_json::json!({
            "origin": [origin.x, origin.y, origin.z],
            "u": [u.x, u.y, u.z],
            "v": [v.x, v.y, v.z],
        })
        .to_string();
        let outcome: DatumPlaneOutcome = self.json("add_datum_plane", &[&payload])?;
        if !outcome.ok {
            return Err(if outcome.error.is_empty() {
                "the edition did not create the plane".to_string()
            } else {
                outcome.error
            });
        }
        Ok(outcome.object)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The entries a pack document flattens to, or the reason it is malformed.
    fn flatten(pack: &str) -> Vec<PackEntry> {
        pack_entries(pack).expect("a well-formed pack")
    }

    /// The scripts of `entries`, in order: the whole of what a pack decides about run
    /// order.
    fn scripts(entries: &[PackEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.script.as_str()).collect()
    }

    /// The order is the loader's, not the pack's, and every entry names the pack.
    #[test]
    fn a_pack_runs_init_then_init_gui_whatever_order_it_lists_them() {
        let pack = r#"{
            "name": "Fasteners",
            "version": 1,
            "files": {
                "InitGui.py": "import FreeCADGui\n",
                "Init.py": "import FreeCAD\n"
            }
        }"#;
        let entries = flatten(pack);
        assert_eq!(scripts(&entries), ["Init.py", "InitGui.py"]);
        assert!(
            entries.iter().all(|entry| entry.name == "Fasteners"),
            "{entries:?}"
        );
        assert_eq!(entries[1].source, "import FreeCADGui\n");
    }

    /// A sibling module or a wasm bundle never travels, and a pack missing one entry
    /// script runs the other without inventing an empty one.
    #[test]
    fn only_the_two_entry_scripts_travel() {
        let pack = r#"{
            "name": "Odd",
            "version": 1,
            "files": {
                "Helper.py": "pass\n",
                "addon.wasm": "not python",
                "InitGui.py": "pass\n"
            }
        }"#;
        let entries = flatten(pack);
        assert_eq!(scripts(&entries), ["InitGui.py"]);
        assert_eq!(entries[0].name, "Odd");

        let empty = flatten(r#"{"name": "Nothing", "version": 1, "files": {}}"#);
        assert!(
            empty.is_empty(),
            "a pack with no entry runs nothing: {empty:?}"
        );
    }

    /// What the interpreter receives is the loader's entry list — no `path`, so the
    /// loader's own `<name>/<script>` default names the traceback, as it does for a tree.
    #[test]
    fn the_payload_is_the_loader_entry_list() {
        let pack = r#"{"name": "Demo", "version": 1, "files": {"Init.py": "pass\n"}}"#;
        let payload = serde_json::to_string(&flatten(pack)).expect("entries serialise");
        let value: serde_json::Value = serde_json::from_str(&payload).expect("valid JSON");
        assert_eq!(
            value,
            serde_json::json!([{"name": "Demo", "script": "Init.py", "source": "pass\n"}])
        );
    }

    /// A pack is malformed or it is not: the message names the problem, and the scripts
    /// inside a well-formed pack are the Python loader's to record (this module never
    /// sees them run).
    #[test]
    fn a_malformed_pack_is_an_error_naming_the_problem() {
        let error = pack_entries("not json").unwrap_err();
        assert!(error.starts_with("mod pack: "), "{error}");

        let error = pack_entries(r#"{"name": "Empty", "version": 1}"#).unwrap_err();
        assert!(error.contains("files"), "the missing map is named: {error}");

        let error = pack_entries(r#"{"version": 1, "files": {}}"#).unwrap_err();
        assert!(error.contains("name"), "the missing name is named: {error}");

        let error = pack_entries(r#"{"name": "", "version": 1, "files": {}}"#).unwrap_err();
        assert!(error.contains("name"), "an empty name is named: {error}");
    }

    /// A runtime that records every call and answers `null`.
    ///
    /// `apply_interaction` is a pure marshalling step, so the whole contract it has to
    /// honour is "what arguments reach the script". The document registry, the kernel
    /// and the app script are downstream of that.
    #[derive(Default)]
    struct Recorder {
        calls: std::cell::RefCell<Vec<(String, Vec<String>)>>,
    }

    impl PythonRuntime for Recorder {
        fn call(&self, function: &str, args: &[&str]) -> Result<String, String> {
            self.calls.borrow_mut().push((
                function.to_string(),
                args.iter().map(|arg| (*arg).to_string()).collect(),
            ));
            Ok("null".to_string())
        }

        fn contract(&self) -> crate::runtime::Contract {
            crate::runtime::Contract::FULL
        }

        fn hello(&self) -> Result<Option<String>, String> {
            Ok(None)
        }

        fn tool(&self, _name: &str) -> Result<Box<dyn Tool>, String> {
            Err("no tools".to_string())
        }

        fn tool_command(&self, _name: &str, _verb: &str) -> bool {
            false
        }

        fn inventor_scene(&self) -> Result<Scene, String> {
            Err("no scene".to_string())
        }
    }

    fn hosted_box() -> InteractionCommit {
        InteractionCommit::new("box", 0, "cut")
            .with_values([
                4.0, 4.0, 4.0, 6.5, 1.5, 10.0, -1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.0,
            ])
            .with_readout("⊖ 4.0 × 4.0 × 4.0 mm")
            .with_element("Face2")
            .creating()
    }

    /// A hosted box (⊕ Add / ⊖ Cut on a face) hands the script the body it anchored on.
    ///
    /// Without this the edition creates a *separate* `Part::Box` at the pressed corner:
    /// the geometry is valid, the toast is right, and nothing was cut. The commit travels
    /// as `(object, manipulator, action, element, values, host)` and the host is a JSON
    /// object naming the document object, never the stage's entity id.
    #[test]
    fn a_hosted_commit_carries_the_body_to_the_script() {
        let host = PythonHost::new(Recorder::default());
        let commit = hosted_box().with_host(
            ferrocad_stage::interaction::CreationHost::element(5, "Face2").resolved("Fillet"),
        );
        host.apply_interaction(&commit, "");

        let calls = host.runtime().calls.borrow();
        let (function, args) = calls.first().expect("the hook was asked");
        assert_eq!(function, "interaction");
        assert_eq!(args.len(), 6, "the host is the sixth argument: {args:?}");
        assert_eq!(args[0], "", "a creating commit names no target object");
        assert_eq!(args[1], "box");
        assert_eq!(args[2], "cut");
        assert_eq!(args[3], "Face2");
        let named: serde_json::Value = serde_json::from_str(&args[5]).expect("host JSON");
        assert_eq!(named["object"], "Fillet");
        assert_eq!(named["element"], "Face2");
    }

    /// An unhosted commit says so with an empty string, which the script reads as `None`.
    #[test]
    fn an_unhosted_commit_sends_an_empty_host() {
        let host = PythonHost::new(Recorder::default());
        host.apply_interaction(&hosted_box(), "");

        let calls = host.runtime().calls.borrow();
        let (_, args) = calls.first().expect("the hook was asked");
        assert_eq!(args.len(), 6);
        assert_eq!(args[5], "", "no host is an empty string, not `null`");
    }
}
