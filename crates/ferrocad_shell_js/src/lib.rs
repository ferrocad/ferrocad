//! The JS scripting surface: [`ScriptHost`] over a page (S7 **spike**).
//!
//! The JS backend is a *composition*, not a fork: the document half is
//! [`ferrocad_shell_rust`](https://crates.io/crates/ferrocad_shell_rust)'s
//! `DocumentBackend`, and this crate supplies the script half the shell asks for
//! through `AppBackend::script_host()`:
//!
//! ```text
//! DocumentBackend (document)  +  JsScriptHost (this crate)  =  the JS backend
//! ```
//!
//! The page owns the module. `www/js-demo.js` installs `window.__ferrocadJs` with
//! `active`, `commands`, `evaluate`, `runCommand`, `stageMeshes`/`stageMeshesBinary`,
//! the event callbacks and the two dialog callbacks; the [`Page`] trait is that
//! contract, and this crate
//! maps its answers onto the seam's types. Nothing here knows GPUI or the document: a
//! command reaches the palette because [`ScriptHost::commands`] is merged into the
//! backend's list, and it runs because [`ScriptHost::run_command`] reaches the page.
//!
//! **The page is a trait, not a browser.** [`WebPage`] is the page a browser host
//! has (`cfg(target_family = "wasm")`, `window.__ferrocadJs`), so this crate builds
//! natively too and its tests drive a fake page — the command merge, the display
//! hook, the document API and the event mapping are all testable without a browser. A
//! desktop host supplies a page over an embedded engine (`rquickjs`, decided in
//! `docs/project/tasks/backend-parity.md` B7) and gets the same behaviour.
//!
//! **The document API.** A JS workbench that edits the document cannot link
//! `ferrocad_core` — a second registry in the same page is a second document. Instead
//! the host hands this half a [`DocumentApi`], which [`Page::install_kernel`] turns
//! into two page functions before the first command runs:
//! `window.ferrocad.call(request)` (JSON text in and out) and
//! `window.ferrocad.dispatch(request)` (a JS object in and out, so an addon does not
//! stringify and parse on every call). The page never sees a `Document`; it sees
//! values, and the host's one document answers.
//!
//! **The presentation channels.** The same kernel also installs
//! `window.ferrocad.overlay(spec)` (a named program overlay described as JSON),
//! `.view(request)` (a presentation request) and `.dialog(spec)` (a declarative dialog).
//! Each is queued in `Session` and rides on the next [`CommandOutcome`], so the shell's
//! existing overlay pull, view apply and modal paths do the work. `mods/AxisOverlayJs`
//! is the shipped example.
//!
//! **Spike scope.** The command list is read once, at boot, from the page; dynamic
//! registration and a JS tool session are the next step. `evaluate`, the event
//! listener, the document API, the display hook, the two document events
//! (`document.edited`, `document.recomputed`), the overlay/view/dialog channels and the
//! dialog round trip are real.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use ferrocad_inventor::{Directives, Event, EventListener, Hit, Scene};
use ferrocad_shell_api::app::ScriptHost;
use ferrocad_shell_api::commands::{CommandInfo, CommandOutcome};
use ferrocad_shell_api::display::StageMesh;
use ferrocad_shell_api::events::{DocumentEvent, DocumentEventSink};
use ferrocad_shell_api::types::{
    ApplyResult, AxisSummary, EvalResult, GridSummary, ManipulatorProbe, ProviderFeature,
    ProviderSkin, WorkbenchReport,
};
use ferrocad_shell_api::view::ViewState;
use ferrocad_shell_api::DocumentApi;
use serde::Deserialize;

pub mod overlay;

pub use overlay::Spec;

/// The generated language facade: `ferrocad.doc`, `ferrocad.Part` and
/// `ferrocad.Mesh`, one function per doorway verb.
///
/// `tools/script_api.py` writes it from the checked-in namespace schemas and its
/// `--check` fails when the file is stale, so a verb that grows a schema entry gains a
/// JS function with no hand-written wrapper. Both hosts evaluate it from here right
/// after `Page::install_kernel` installs `ferrocad.call`/`.dispatch`: the browser's
/// `WebPage` and the desktop's `EnginePage`. It lives beside this crate because the
/// crate is what evaluates it, and it is published, so the `include_str!` must stay
/// inside the package.
pub const FACADE: &str = include_str!("facade.js");

/// The callables a page keeps for the session.
///
/// `call` is the document API. `overlay`, `view` and `dialog` are the three
/// presentation channels a page may use without editing the document: an authored
/// program overlay, a `{"view": …}` request, and a declarative dialog. Each answers
/// an empty string on success or the reason it refused, because a JS call cannot
/// return a Rust `Result` across QuickJS/wasm-bindgen without an exception type the
/// page would have to know.
pub struct Kernel {
    /// `window.ferrocad.call(request)`: JSON in, JSON out, the host's one document.
    pub call: Arc<dyn Fn(String) -> String + Send + Sync>,
    /// `window.ferrocad.dispatch(request)`: the same API over values.
    ///
    /// A page that can carry a value installs this (the browser does); the JSON helper
    /// stays for bundles and for an embedder that only has text.
    pub dispatch: Arc<dyn Fn(serde_json::Value) -> serde_json::Value + Send + Sync>,
    /// `window.ferrocad.overlay(spec)`: register, replace or remove a program overlay.
    pub overlay: Arc<dyn Fn(String) -> String + Send + Sync>,
    /// `window.ferrocad.view(request)`: queue a presentation request for the next
    /// command outcome.
    pub view: Arc<dyn Fn(String) -> String + Send + Sync>,
    /// `window.ferrocad.dialog(spec)`: queue a declarative dialog for the next command
    /// outcome.
    pub dialog: Arc<dyn Fn(String) -> String + Send + Sync>,
}

/// The prefix every dialog token this half mints carries (`Session::dialog`).
///
/// `owns_dialog` answers from it, so a chain can route an accept to the JS page even
/// when the Python half is its primary.
const DIALOG_PREFIX: &str = "js-";

/// The per-session state behind the three presentation channels.
///
/// A page has no document and no shell, so it hands the host a description and the
/// host does the work. The queues are drained into the next [`CommandOutcome`]: the
/// shell already knows how to apply a view, render a dialog and pull an overlay, so
/// the bridge adds no second dispatch path.
#[derive(Default)]
struct Session {
    pending_dialog: Mutex<Option<(String, ferrocad_shell_api::DialogSpec)>>,
    pending_view: Mutex<Option<ferrocad_shell_api::view::ViewRequest>>,
    overlays: Mutex<std::collections::HashSet<String>>,
    tokens: AtomicU64,
}

impl Session {
    /// Apply one overlay description, tracking the names this page owns so a page
    /// that goes away does not leave a scene behind.
    fn overlay(&self, text: &str) -> Result<(), String> {
        match overlay::parse(text)? {
            Spec::Put { name, scene } => {
                ferrocad_inventor::overlays::put_named(name.clone(), scene);
                self.overlays.lock().unwrap().insert(name);
            }
            Spec::Remove(name) => {
                ferrocad_inventor::overlays::remove_named(&name);
                self.overlays.lock().unwrap().remove(&name);
            }
            Spec::RemoveAll => {
                let names: Vec<String> = self.overlays.lock().unwrap().drain().collect();
                for name in names {
                    ferrocad_inventor::overlays::remove_named(&name);
                }
            }
        }
        Ok(())
    }

    /// Queue one presentation request. The next command outcome carries it.
    fn view(&self, text: &str) -> Result<(), String> {
        let request = serde_json::from_str(text)
            .map_err(|error| format!("view request is not JSON: {error}"))?;
        *self.pending_view.lock().unwrap() = Some(request);
        Ok(())
    }

    /// Queue one dialog spec and mint its token.
    fn dialog(&self, text: &str) -> Result<(), String> {
        let spec: ferrocad_shell_api::DialogSpec = serde_json::from_str(text)
            .map_err(|error| format!("dialog spec is not JSON: {error}"))?;
        if spec.fields.is_empty() {
            return Err("a dialog needs at least one field".to_string());
        }
        let token = format!(
            "{DIALOG_PREFIX}{}",
            self.tokens.fetch_add(1, Ordering::Relaxed) + 1
        );
        *self.pending_dialog.lock().unwrap() = Some((token, spec));
        Ok(())
    }

    /// Drop anything the page queued before a command runs, so a stale request
    /// cannot attach itself to the wrong outcome.
    fn clear_pending(&self) {
        self.pending_dialog.lock().unwrap().take();
        self.pending_view.lock().unwrap().take();
    }

    /// Move the queued dialog/view into `outcome`.
    fn take_outcome(&self, outcome: &mut CommandOutcome) {
        if let Some((token, spec)) = self.pending_dialog.lock().unwrap().take() {
            outcome.dialog = Some(spec);
            outcome.token = Some(token);
        }
        let view = self.pending_view.lock().unwrap().take();
        if outcome.view.is_none() {
            outcome.view = view;
        }
    }

    /// Drop every overlay this page registered.
    fn clear_overlays(&self) {
        let names: Vec<String> = self.overlays.lock().unwrap().drain().collect();
        for name in names {
            ferrocad_inventor::overlays::remove_named(&name);
        }
    }
}

/// Everything this half asks of a page.
///
/// One trait, three implementations: the browser's `window.__ferrocadJs`
/// ([`WebPage`]), an embedded engine on the desktop, and a test's fake. Every method
/// answers `Result<_, String>` because a page is foreign code — a missing hook is a
/// value, never a panic.
/// What a page's command answered.
///
/// A page may answer the original boolean — it ran or refused — or a JSON
/// [`CommandOutcome`](ferrocad_shell_api::commands::CommandOutcome), which is how it
/// starts a tool (`{"tool": "js:polyline"}`) or claims a view. Both forms are the same
/// `runCommand` hook, so a page that only returns booleans keeps working.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandAnswer {
    /// The page ran the command (`true`) or refused it (`false`).
    Ran(bool),
    /// The page's JSON outcome.
    Outcome(String),
}

pub trait Page: Send + Sync {
    /// Whether the page installed its JS surface at all.
    fn active(&self) -> Result<bool, String>;

    /// The page's command list: a JSON array of `{ id, label, tooltip }`.
    fn commands(&self) -> Result<String, String>;

    /// Evaluate one console line; the answer is what it printed or returned.
    fn evaluate(&self, code: &str) -> Result<String, String>;

    /// Run one of the page's commands: whether it ran, or its JSON outcome.
    fn run_command(&self, id: &str) -> Result<CommandAnswer, String>;

    /// A viewport event, for a page that draws its own scene.
    fn on_event(&self, _kind: &str, _x: i32, _y: i32, _entity: u32) -> Result<(), String> {
        Ok(())
    }

    /// One document event: its id and its payload as JSON. A page with no hook is
    /// silent, not an error.
    fn on_document_event(&self, _id: &str, _payload: &str) -> Result<(), String> {
        Ok(())
    }

    /// The script's recompute callbacks: `names` is a JSON array of object names.
    ///
    /// The doorway calls this between recompute passes, with no document lock held, so
    /// the page may write through the facade. A page with no hook is silent — its
    /// objects stay parked until it grows one — which is why this is not an error.
    fn on_recompute(&self, _names: &str) -> Result<(), String> {
        Ok(())
    }

    /// The shell's presentation state, as JSON (`{ "axis": …, "grid": … }`).
    ///
    /// A page that draws a feature (the axis/grid overlay) mirrors the shared policy
    /// from here, so the feature's one switch and style control it too.
    fn on_view_state(&self, _state: &str) -> Result<(), String> {
        Ok(())
    }

    /// The display hook: a JSON array of stage meshes for the objects the document
    /// cannot mesh, or `[]` when it adds nothing.
    ///
    /// `have` is a JSON array of the object names the document already meshed, so a
    /// hook does not re-tessellate a shape the backend has. `Err` means "the page has
    /// no hook"; [`JsScriptHost::stage_meshes`] turns the first answer into the
    /// distinction between a quiet page and a broken hook.
    fn stage_meshes(&self, _have: &str) -> Result<String, String> {
        Err("the page has no stageMeshes hook".to_string())
    }

    /// The display hook's optional binary body (`ferrocad_stage_meshes_bin`).
    ///
    /// `Ok(None)` means the page (or its bundle) has no binary hook and the caller
    /// uses [`stage_meshes`](Self::stage_meshes). The bytes are **undecoded**: the
    /// seam decodes them once with `StageMesh::from_binary`, the same decoder the
    /// desktop host uses.
    fn stage_meshes_binary(&self, _have: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    /// The page's manipulable elements on one object, as a JSON array of the
    /// declarative-handle wire form (`ferrocad_shell_core::workbench::manipulators`).
    ///
    /// `request` is `{"object": …, "element": …}` (`element` is `null` for the whole
    /// body). The answer is `{"specs": […]}`. `Err` means the page owns no interaction
    /// provider — the quiet answer; an empty array is a page that owns the hook and has
    /// nothing for this object.
    ///
    /// The wire form is the one a Python workbench declares, so a JS handle and a Python
    /// handle reach the stage by the same path and only one of them is ever written.
    fn manipulator_specs(&self, _request: &str) -> Result<String, String> {
        Err("the page has no manipulatorSpecs hook".to_string())
    }

    /// Apply one interaction the page's own manipulator produced.
    ///
    /// `request` is the commit as JSON — `object`, `manipulator`, `action`, `element`,
    /// `values`, `target`, `readout`, `creates`, and the `host` a creating tool anchored
    /// on. The answer is a JSON `{"ok": bool, "error": string}`. `Err` means the page
    /// owns no provider for this commit, so the document half's own arm runs.
    fn apply_interaction(&self, _request: &str) -> Result<String, String> {
        Err("the page has no applyInteraction hook".to_string())
    }

    /// The value range the page's kernel accepts for one manipulator.
    ///
    /// `request` is `{"object": …, "element": …, "manipulator": …}`; the answer is a
    /// JSON `{"min", "max", "note", "values"}` or `null` when it found no bound. `Err`
    /// means the page has no opinion, which keeps the range the host derived.
    fn manipulator_probe(&self, _request: &str) -> Result<String, String> {
        Err("the page has no manipulatorProbe hook".to_string())
    }

    /// Resolve one of the page's interactive tools.
    ///
    /// `name` is what the `js:` tool id carried (`js:polyline` → `polyline`). The answer
    /// is the tool's declaration — `{"picksWorkplane": bool, "status": {...}}` — or
    /// `Err` when the page has no such tool, which is what makes the shell refuse the
    /// id.
    fn tool(&self, _name: &str) -> Result<String, String> {
        Err("the page has no tool hook".to_string())
    }

    /// One pointer event for a page tool.
    ///
    /// `request` is `{"event": {kind, x, y, button, world, normal, part}, "snap": …}`;
    /// the answer is `{"items": [...], "status": {...}, "completed": bool}`.
    fn tool_event(&self, _name: &str, _request: &str) -> Result<String, String> {
        Err("the page has no toolEvent hook".to_string())
    }

    /// An editing key the host did not consume: whether the page's tool took it.
    fn tool_key(&self, _name: &str, _key: &str, _ctrl: bool) -> Result<bool, String> {
        Err("the page has no toolKey hook".to_string())
    }

    /// A session verb (`cancel`/`finish`) for a page tool.
    ///
    /// The answer is `{"cancelled": bool, "items": [...], "status": {...}}` (extra keys
    /// ignored), so the tool's cached visuals follow the answer. The page commits its
    /// own work in `finish`; the shell reloads the model afterwards, as it does for a
    /// Python tool.
    fn tool_command(&self, _name: &str, _verb: &str) -> Result<String, String> {
        Err("the page has no toolCommand hook".to_string())
    }

    /// Hand the page the host's channels: the document API and the three presentation
    /// sinks (overlay, view, dialog).
    ///
    /// The page keeps them for the session as `window.ferrocad.call`, `.overlay`,
    /// `.view` and `.dialog` (or the engine's equivalent). `Err` means the page takes
    /// none of them — it registers commands only, which is a valid page.
    fn install_kernel(&self, _kernel: Kernel) -> Result<(), String> {
        Err("the page takes no kernel".to_string())
    }

    /// A dialog the page opened on `token` was accepted with `values` as JSON.
    ///
    /// The answer is a JSON [`CommandOutcome`]; an empty string is `{ok: true}`. A page
    /// with no hook reports it.
    fn dialog_accept(&self, _token: &str, _values: &str) -> Result<String, String> {
        Err("the page has no dialog hook".to_string())
    }

    /// A dialog the page opened on `token` was cancelled.
    fn dialog_cancel(&self, _token: &str) -> Result<String, String> {
        Err("the page has no dialog hook".to_string())
    }

    /// The provider features the page registered, as JSON `ProviderFeature[]`.
    ///
    /// A page with no provider registry answers `Err`, which the host reads as "this
    /// half owns no providers" and leaves the document half's native entries alone.
    fn providers(&self) -> Result<String, String> {
        Err("the page has no provider registry".to_string())
    }

    /// Switch `feature` to `backend` and return a JSON `CommandOutcome`.
    ///
    /// The page runs its own `deactivate`/`activate` callbacks and returns the merged
    /// `{"view": …}` claim, exactly as the Python registry does.
    fn set_provider(&self, _feature: &str, _backend: &str) -> Result<String, String> {
        Err("the page has no provider registry".to_string())
    }

    /// Deactivate `feature`'s applied backend without selecting another.
    ///
    /// The chain calls this when a feature moves to a backend this page does not
    /// list: the page runs its active backend's `deactivate` (removing the overlay)
    /// and returns the released `{"view": …}` claim.
    fn release_provider(&self, _feature: &str) -> Result<String, String> {
        Err("the page has no provider registry".to_string())
    }

    /// Ask the active backend of `feature` to re-read its state.
    fn refresh_provider(&self, _feature: &str) -> Result<String, String> {
        Err("the page has no provider registry".to_string())
    }

    /// The page's summary for `feature` (`AxisSummary`/`GridSummary` JSON), or `null`.
    fn provider_summary(&self, _feature: &str) -> Result<String, String> {
        Err("the page has no provider registry".to_string())
    }

    /// The active backend's WGSL skin for `feature`, as `{"source": …}` JSON.
    fn provider_skin(&self, _feature: &str) -> Result<String, String> {
        Err("the page has no provider registry".to_string())
    }
}

impl Drop for JsScriptHost {
    fn drop(&mut self) {
        self.session.clear_overlays();
    }
}

/// One page's tool, as the shared JSON wire sees it.
///
/// The page addresses its tools by name (`toolEvent(name, …)`), so the channel carries
/// it; [`ferrocad_shell_api::tool::JsonTool`] stays name-agnostic so the wasm half can
/// reuse it.
struct PageToolChannel {
    page: Arc<dyn Page>,
    name: String,
}

impl ferrocad_shell_api::tool::ToolChannel for PageToolChannel {
    fn event(&self, request: &str) -> Result<String, String> {
        self.page.tool_event(&self.name, request)
    }

    fn key(&self, key: &str, ctrl: bool) -> Result<bool, String> {
        self.page.tool_key(&self.name, key, ctrl)
    }

    fn command(&self, verb: &str) -> Result<String, String> {
        self.page.tool_command(&self.name, verb)
    }
}

/// The script half of the JS backend.
///
/// It owns the page and the two things read once per session: the page's command
/// list and whether its display hook ever answered.
pub struct JsScriptHost {
    page: Arc<dyn Page>,
    /// The page's commands. They are static for the session: the page declares them
    /// before the module boots.
    commands: OnceLock<Vec<CommandInfo>>,
    /// Whether `stageMeshes` has answered successfully (see [`Self::stage_meshes`]).
    ///
    /// Presence of the value *is* the answer: a `OnceLock<bool>` would latch the first
    /// miss and then report every later failure as "no hook".
    installed: OnceLock<()>,
    /// The presentation channels' queues, shared with the kernel's closures.
    session: Arc<Session>,
    /// Whether to time the display decode, from the browser's `?stage-timing` flag.
    /// Off by default and never set natively.
    stage_timing: bool,
    /// Whether to skip the binary body and take the JSON path anyway, from the
    /// browser's `?force-json` flag. It exists so the JSON decode baseline can be
    /// measured on the same page; it is off by default.
    force_json_stage: bool,
}

impl JsScriptHost {
    /// A JS half over `page`, with no document access: `evaluate` still runs, a
    /// document API command fails at the page.
    pub fn new(page: Arc<dyn Page>) -> Self {
        Self {
            page,
            commands: OnceLock::new(),
            installed: OnceLock::new(),
            session: Arc::new(Session::default()),
            stage_timing: false,
            force_json_stage: false,
        }
    }

    /// Time the display decode and publish the sample (see
    /// [`stage_clock`]/[`report_stage_timing`]). The browser sets this from
    /// `?stage-timing`; it defaults off and is a no-op on a native build.
    pub fn set_stage_timing(&mut self, enabled: bool) {
        self.stage_timing = enabled;
    }

    /// Force the JSON display path even when the bundle exports a binary body.
    ///
    /// The browser sets this from `?force-json` so the JSON decode baseline is taken
    /// on the same page; it defaults off.
    pub fn set_force_json_stage(&mut self, enabled: bool) {
        self.force_json_stage = enabled;
    }

    /// A JS half that hands the page the document and the presentation channels.
    ///
    /// Runs once, when the backend is composed, so `window.ferrocad.call()` is ready
    /// before the first command. A page that refuses the door (no loader hook) is
    /// logged and left without a document rather than failing the whole boot: the
    /// shell, the viewport and the console keep working.
    pub fn with_kernel(page: Arc<dyn Page>, api: Arc<dyn DocumentApi>) -> Self {
        let session = Arc::new(Session::default());
        let dispatch_api = Arc::clone(&api);
        let dispatch: Arc<dyn Fn(serde_json::Value) -> serde_json::Value + Send + Sync> =
            Arc::new(move |request: serde_json::Value| dispatch_api.dispatch(request));
        let call: Arc<dyn Fn(String) -> String + Send + Sync> =
            Arc::new(move |request: String| api.call(&request));

        let overlay = {
            let session = Arc::clone(&session);
            Arc::new(move |text: String| match session.overlay(&text) {
                Ok(()) => String::new(),
                Err(error) => error,
            }) as Arc<dyn Fn(String) -> String + Send + Sync>
        };
        let view = {
            let session = Arc::clone(&session);
            Arc::new(move |text: String| match session.view(&text) {
                Ok(()) => String::new(),
                Err(error) => error,
            }) as Arc<dyn Fn(String) -> String + Send + Sync>
        };
        let dialog = {
            let session = Arc::clone(&session);
            Arc::new(move |text: String| match session.dialog(&text) {
                Ok(()) => String::new(),
                Err(error) => error,
            }) as Arc<dyn Fn(String) -> String + Send + Sync>
        };

        let kernel = Kernel {
            call,
            dispatch,
            overlay,
            view,
            dialog,
        };
        if let Err(error) = page.install_kernel(kernel) {
            log::error!("ferrocad js: the page did not take the document: {error}");
        }
        Self {
            page,
            commands: OnceLock::new(),
            installed: OnceLock::new(),
            session,
            stage_timing: false,
            force_json_stage: false,
        }
    }

    /// The runner a doorway installs so a scripted recompute reaches the page.
    ///
    /// It turns the pending names into one JSON array and calls the page's
    /// `onRecompute`; a missing hook or a raising callback is logged, never fatal — the
    /// doorway keeps its own pass bound, so a page that cannot converge still stops.
    pub fn recompute_runner(page: &Arc<dyn Page>) -> Arc<dyn Fn(&[String]) + Send + Sync> {
        let page = Arc::clone(page);
        Arc::new(move |names: &[String]| {
            let Ok(names) = serde_json::to_string(names) else {
                return;
            };
            if let Err(error) = page.on_recompute(&names) {
                log::debug!("ferrocad js: onRecompute: {error}");
            }
        })
    }

    /// The page, for a host that needs to ask it something directly.
    pub fn page(&self) -> &Arc<dyn Page> {
        &self.page
    }

    /// A page's JSON outcome as a [`CommandOutcome`], with any overlay/view it queued
    /// during the call folded in.
    fn outcome_from_page(&self, result: Result<String, String>) -> CommandOutcome {
        match result {
            Ok(json) => {
                let mut outcome = parse_outcome(&json);
                self.session.take_outcome(&mut outcome);
                outcome
            }
            Err(error) => CommandOutcome {
                ok: false,
                error: format!("js: {error}"),
                ..Default::default()
            },
        }
    }

    /// Send one event to the page.
    fn forward(&self, event: &DocumentEvent) {
        let Ok(payload) = serde_json::to_string(&event.payload) else {
            return;
        };
        if let Err(error) = self.page.on_document_event(event.id, &payload) {
            log::debug!("ferrocad js: no onDocumentEvent hook: {error}");
        }
    }
}

/// Whether `page` installed its JS surface. The host asks this before it adds a
/// [`JsScriptHost`], so a page without the module gets the plain Rust backend.
pub fn available(page: &dyn Page) -> bool {
    page.active().unwrap_or(false)
}

/// The page's event target.
///
/// The document API holds one too (`DocApi::with_events`), so an addon's own
/// `create`/`set` is announced exactly like an edit the shell made.
pub struct PageEvents {
    page: Arc<dyn Page>,
}

impl PageEvents {
    /// Send this document's events to `page`.
    pub fn new(page: Arc<dyn Page>) -> Self {
        Self { page }
    }
}

impl DocumentEventSink for PageEvents {
    fn document_event(&self, event: &DocumentEvent) {
        let Ok(payload) = serde_json::to_string(&event.payload) else {
            return;
        };
        if let Err(error) = self.page.on_document_event(event.id, &payload) {
            log::debug!("ferrocad js: no onDocumentEvent hook: {error}");
        }
    }
}

impl ScriptHost for JsScriptHost {
    fn evaluate(&self, code: &str) -> Result<EvalResult, String> {
        match self.page.evaluate(code) {
            Ok(output) => Ok(EvalResult { ok: true, output }),
            Err(error) => Ok(EvalResult {
                ok: false,
                output: error,
            }),
        }
    }

    fn load_workbenches(&self) -> Result<WorkbenchReport, String> {
        // ES modules are loaded by the page before the shell boots; there is no
        // workbench script to execute here.
        Ok(WorkbenchReport::default())
    }

    fn tool(&self, name: &str) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
        let declaration = self.page.tool(name)?;
        Ok(Box::new(ferrocad_shell_api::tool::JsonTool::new(
            PageToolChannel {
                page: Arc::clone(&self.page),
                name: name.to_string(),
            },
            name,
            &declaration,
        )?))
    }

    fn tool_command(&self, name: &str, verb: &str) -> bool {
        self.page.tool_command(name, verb).is_ok()
    }

    fn inventor_scene(&self) -> Result<Scene, String> {
        Ok(Scene::default())
    }

    fn event_listener(&self) -> Box<dyn EventListener> {
        Box::new(JsEventListener {
            page: Arc::clone(&self.page),
        })
    }

    fn on_document_event(&self, event: &DocumentEvent) {
        self.forward(event);
    }

    /// Mirror the shell's presentation state into the page, so an overlay renders the
    /// feature's one shared policy (and follows its one switch).
    fn on_view_state_changed(&self, state: &ViewState) {
        let payload = view_state_json(state);
        if let Err(error) = self.page.on_view_state(&payload) {
            log::debug!("ferrocad js: no onViewState hook: {error}");
        }
    }

    /// The page's display hook, when it installed one.
    ///
    /// A page that only registers commands has no `stageMeshes`, and a failed call is
    /// then not an error — it means "the document's own rows stand", which is what
    /// `None` says. The distinction is cached on the first answer, so a broken hook
    /// reports and a missing one stays quiet.
    fn stage_meshes(&self, have: &[&str]) -> Option<Result<Vec<StageMesh>, String>> {
        let have = serde_json::to_string(have).ok()?;
        // Prefer the bundle's binary body when it exports one: the same rows with a
        // smaller transfer. A page without the hook answers `None`, so a JS-only page
        // and an old bundle keep the JSON path unchanged. `force_json_stage` is the
        // measurement's JSON baseline: it skips the binary body on the same page.
        if !self.force_json_stage {
            match self.page.stage_meshes_binary(&have) {
                Ok(Some(bytes)) => {
                    let _ = self.installed.set(());
                    // Time only the decode, not the transport: condition 2 of the browser
                    // rule is about `StageMesh::from_binary`, and folding the `#takeBytes`
                    // copy into it would fold the 0.514× body win into the decode number.
                    // Off by default, so a normal page pays no clock call.
                    let started = self.stage_timing.then(stage_clock);
                    let decoded = StageMesh::from_binary(&bytes);
                    if let Some(started) = started {
                        let rows = decoded.as_ref().map(|rows| rows.len()).unwrap_or(0);
                        report_stage_timing(stage_clock() - started, rows, bytes.len(), "binary");
                    }
                    return Some(decoded);
                }
                Ok(None) => {}
                Err(error) => log::debug!("ferrocad js: no binary stageMeshes hook: {error}"),
            }
        }
        match self.page.stage_meshes(&have) {
            Ok(json) => {
                let _ = self.installed.set(());
                // The JSON baseline: same page, same mesh, same run as a forced
                // `?force-json`; timed around the parse, not the string transfer.
                let started = self.stage_timing.then(stage_clock);
                let decoded = StageMesh::from_json_array(&json);
                if let Some(started) = started {
                    let rows = decoded.as_ref().map(|rows| rows.len()).unwrap_or(0);
                    report_stage_timing(stage_clock() - started, rows, json.len(), "json");
                }
                Some(decoded)
            }
            Err(error) => {
                if self.installed.get().is_none() {
                    log::debug!("ferrocad js: no stageMeshes hook: {error}");
                    return None;
                }
                log::error!("ferrocad js: stageMeshes failed: {error}");
                Some(Err(format!("stageMeshes: {error}")))
            }
        }
    }

    /// A workbench's declarative handles, when the page owns interaction.
    ///
    /// The wire form is the one a Python mod declares
    /// (`ferrocad_shell_core::workbench::manipulators`), so the shell validates a JS
    /// handle with the same code it validates a Python one with. `None` means the page
    /// has no `manipulatorSpecs` hook (or answered something that is not the envelope),
    /// which leaves the document half's own handles alone.
    fn manipulator_specs(
        &self,
        object: &str,
        element: Option<&str>,
    ) -> Option<Vec<serde_json::Value>> {
        #[derive(Deserialize)]
        struct Envelope {
            #[serde(default)]
            specs: Vec<serde_json::Value>,
        }
        let request = serde_json::json!({ "object": object, "element": element }).to_string();
        let answer = self.page.manipulator_specs(&request).ok()?;
        serde_json::from_str::<Envelope>(&answer)
            .ok()
            .map(|envelope| envelope.specs)
    }

    /// Apply the commit the page's own manipulator produced.
    ///
    /// The commit travels whole — the values, the element, and the body a creating tool
    /// anchored on — because the page owns the edit: it writes through the doorway (a
    /// property, a `Part` verb) and answers whether that worked. `None` hands the commit
    /// back to the document half, which is the `runtime=plain` fallback.
    fn apply_interaction(
        &self,
        commit: &ferrocad_stage::InteractionCommit,
        object: &str,
    ) -> Option<ApplyResult> {
        let request = serde_json::json!({
            "object": object,
            "manipulator": commit.manipulator,
            "action": commit.action,
            "element": commit.element,
            "values": commit.values,
            "target": commit.target,
            "readout": commit.readout,
            "creates": commit.creates,
            "host": commit.host.as_ref().map(|host| serde_json::json!({
                "entity": host.entity,
                "element": host.element,
                "object": host.object,
            })),
        })
        .to_string();
        let answer = self.page.apply_interaction(&request).ok()?;
        serde_json::from_str::<Option<ApplyResult>>(&answer)
            .ok()
            .flatten()
    }

    /// The value range the page's kernel accepts for one manipulator.
    fn manipulator_probe(
        &self,
        object: &str,
        element: Option<&str>,
        manipulator: &str,
    ) -> Option<Result<Option<ManipulatorProbe>, String>> {
        let request = serde_json::json!({
            "object": object,
            "element": element,
            "manipulator": manipulator,
        })
        .to_string();
        let answer = self.page.manipulator_probe(&request).ok()?;
        Some(
            serde_json::from_str::<Option<ManipulatorProbe>>(&answer)
                .map_err(|error| format!("manipulatorProbe: {error}")),
        )
    }

    fn commands(&self) -> Vec<CommandInfo> {
        self.commands
            .get_or_init(|| read_commands(&*self.page))
            .clone()
    }

    /// The provider registry the page exposed, or an empty list.
    ///
    /// A JS workbench registers its providers in the page (it cannot call the kernel at
    /// import time), so the host asks the page for the manifests. A page with no
    /// `providers` hook answers `Err` and the list is empty — the document half then
    /// keeps its native entries, which is the "no JS provider" case.
    fn provider_features(&self) -> Vec<ProviderFeature> {
        self.page
            .providers()
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    /// Switch a feature's active backend through the page's registry.
    ///
    /// `None` when the page does not list `(feature, backend)`: the chain routes a
    /// switch to the one host that can run it, so a page that only implements one
    /// backend must not answer for another.
    fn set_provider(&self, feature: &str, backend: &str) -> Option<CommandOutcome> {
        let listed = self.provider_features().iter().any(|entry| {
            entry.feature == feature
                && entry
                    .providers
                    .iter()
                    .any(|provider| provider.backend == backend)
        });
        if !listed {
            return None;
        }
        self.session.clear_pending();
        Some(self.outcome_from_page(self.page.set_provider(feature, backend)))
    }

    /// Deactivate the page's active backend for `feature` (see `HostChain`).
    fn release_provider(&self, feature: &str) -> Option<CommandOutcome> {
        if !self
            .provider_features()
            .iter()
            .any(|entry| entry.feature == feature)
        {
            return None;
        }
        self.session.clear_pending();
        Some(self.outcome_from_page(self.page.release_provider(feature)))
    }

    /// Ask the page's active backend to re-read its state.
    fn refresh_providers(&self, feature: &str) -> Option<CommandOutcome> {
        if !self
            .provider_features()
            .iter()
            .any(|entry| entry.feature == feature)
        {
            return None;
        }
        self.session.clear_pending();
        Some(self.outcome_from_page(self.page.refresh_provider(feature)))
    }

    /// The active backend's skin, when the page supplies one.
    fn provider_skin(&self, feature: &str) -> Option<String> {
        self.page
            .provider_skin(feature)
            .ok()
            .and_then(|json| serde_json::from_str::<ProviderSkin>(&json).ok())
            .and_then(|skin| skin.source)
    }

    /// The JS provider's axis summary, or `None` when the native backend is active.
    fn axis_summary(&self) -> Option<AxisSummary> {
        self.page.provider_summary("axis").ok().and_then(|json| {
            serde_json::from_str::<Option<AxisSummary>>(&json)
                .ok()
                .flatten()
        })
    }

    /// The JS provider's grid summary, or `None` when the native backend is active.
    fn grid_summary(&self) -> Option<GridSummary> {
        self.page.provider_summary("grid").ok().and_then(|json| {
            serde_json::from_str::<Option<GridSummary>>(&json)
                .ok()
                .flatten()
        })
    }

    fn run_command(&self, id: &str) -> Option<CommandOutcome> {
        if !self.commands().iter().any(|command| command.id == id) {
            return None;
        }
        self.session.clear_pending();
        let mut outcome = match self.page.run_command(id) {
            Ok(CommandAnswer::Ran(true)) => CommandOutcome {
                ok: true,
                status: format!("js: ran {id}"),
                ..Default::default()
            },
            Ok(CommandAnswer::Ran(false)) => CommandOutcome {
                ok: false,
                error: format!("js: {id} refused"),
                ..Default::default()
            },
            Ok(CommandAnswer::Outcome(text)) => {
                let mut outcome = parse_outcome(&text);
                if outcome.ok && outcome.status.is_empty() {
                    outcome.status = format!("js: ran {id}");
                }
                outcome
            }
            Err(error) => CommandOutcome {
                ok: false,
                error: format!("js: {error}"),
                ..Default::default()
            },
        };
        if outcome.ok {
            self.session.take_outcome(&mut outcome);
        }
        Some(outcome)
    }

    /// Accept a dialog the page opened. The page owns the values, so its answer is a
    /// JSON `CommandOutcome`; the queued view (a cross-claim, a repaint trigger) rides
    /// on the same outcome.
    fn dialog_accept(&self, token: &str, values: &serde_json::Value) -> Option<CommandOutcome> {
        let values = serde_json::to_string(values).ok()?;
        match self.page.dialog_accept(token, &values) {
            Ok(text) => {
                let mut outcome = parse_outcome(&text);
                self.session.take_outcome(&mut outcome);
                Some(outcome)
            }
            Err(error) => Some(CommandOutcome {
                ok: false,
                error: format!("js: {error}"),
                ..Default::default()
            }),
        }
    }

    /// Cancel a dialog the page opened. Its only work is to drop any values it held.
    fn dialog_cancel(&self, token: &str) -> Option<CommandOutcome> {
        self.session.clear_pending();
        match self.page.dialog_cancel(token) {
            Ok(text) => Some(parse_outcome(&text)),
            Err(error) => Some(CommandOutcome {
                ok: false,
                error: format!("js: {error}"),
                ..Default::default()
            }),
        }
    }

    /// This half mints every JS dialog token as `js-{serial}`.
    fn owns_dialog(&self, token: &str) -> bool {
        token.starts_with(DIALOG_PREFIX)
    }
}

/// One entry of the page's command list.
#[derive(Deserialize)]
struct PageCommand {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    tooltip: String,
    /// The surfaces the shell groups commands by (`"axis"`, `"grid"`, …).
    #[serde(default)]
    group: String,
    /// `"ForEdit"`, `"ForView"`, … (metadata only).
    #[serde(default)]
    cmd_type: String,
    /// `GetResources()["FerroCAD_Surface"]`; absent keeps the command hidden.
    #[serde(default)]
    surface: String,
    /// `GetResources()["FerroCAD_Parent"]`: the popover's primary command.
    #[serde(default)]
    parent: String,
}

impl PageCommand {
    fn into_command(self) -> CommandInfo {
        CommandInfo {
            menu: if self.label.is_empty() {
                self.id.clone()
            } else {
                self.label
            },
            tooltip: self.tooltip,
            cmd_type: if self.cmd_type.is_empty() {
                "ForEdit".to_string()
            } else {
                self.cmd_type
            },
            group: if self.group.is_empty() {
                "JS".to_string()
            } else {
                self.group
            },
            surface: if self.surface.is_empty() {
                "hidden".to_string()
            } else {
                self.surface
            },
            parent: self.parent,
            enabled: true,
            id: self.id,
            ..Default::default()
        }
    }
}

/// A page's answer to a dialog callback as a [`CommandOutcome`].
///
/// An empty answer is success. Malformed JSON is a refusal the shell can show, not a
/// panic: the page is foreign code.
fn parse_outcome(text: &str) -> CommandOutcome {
    if text.trim().is_empty() {
        return CommandOutcome {
            ok: true,
            ..Default::default()
        };
    }
    match serde_json::from_str::<CommandOutcome>(text) {
        Ok(outcome) => outcome,
        Err(error) => CommandOutcome {
            ok: false,
            error: format!("js: the answer is not a command outcome: {error}"),
            ..Default::default()
        },
    }
}

/// The shell's presentation state as the page's `onViewState` sees it.
///
/// Only the fields an overlay renders are sent: the axis style (linear stem inks and
/// the shared switch) and the grid switch/claim. A page that draws a feature mirrors
/// these and publishes from them, so the feature's one settings form and one switch
/// control every backend.
fn view_state_json(state: &ViewState) -> String {
    let axis = &state.axis;
    serde_json::json!({
        "axis": {
            "enabled": axis.enabled,
            "colors": axis
                .colors
                .iter()
                .map(|color| [color[0], color[1], color[2]])
                .collect::<Vec<[f32; 3]>>(),
            "opacity": axis.opacity,
            "length": axis.length,
            "width": axis.width,
            "origin": axis.origin,
            "labels": axis.labels,
            "ghost_alpha": axis.ghost_alpha,
        },
        "grid": {
            "enabled": state.grid,
            "overlay": state.grid_overlay,
        },
    })
    .to_string()
}

/// Read the page's command list once. A page that cannot answer is a page with no
/// commands, not a boot failure.
fn read_commands(page: &dyn Page) -> Vec<CommandInfo> {
    let json = match page.commands() {
        Ok(json) => json,
        Err(error) => {
            log::error!("ferrocad js: commands failed: {error}");
            return Vec::new();
        }
    };
    match serde_json::from_str::<Vec<PageCommand>>(&json) {
        Ok(entries) => entries.into_iter().map(PageCommand::into_command).collect(),
        Err(error) => {
            log::error!("ferrocad js: bad command list: {error}");
            Vec::new()
        }
    }
}

/// Forwards viewport events to the page.
///
/// `entity` is the picked stage entity (`0` for a miss); the page maps it to an
/// object name if it wants one. Returning `false` means the scene is unchanged.
struct JsEventListener {
    page: Arc<dyn Page>,
}

impl EventListener for JsEventListener {
    fn on_event(
        &mut self,
        event: &Event,
        hit: Option<&Hit>,
        _scene: &mut Scene,
        _directives: &Directives,
    ) -> bool {
        let kind = match event {
            Event::MouseMove { .. } => "move",
            Event::MouseButton { down: true, .. } => "press",
            Event::MouseButton { down: false, .. } => "release",
            Event::MouseLeave => "leave",
        };
        let [x, y] = event.position().unwrap_or([0, 0]);
        let entity = hit.map(|hit| hit.id.0).unwrap_or(0);
        if let Err(error) = self.page.on_event(kind, x, y, entity) {
            log::error!("ferrocad js: onEvent failed: {error}");
            return false;
        }
        false
    }
}

/// The page a browser host has: `window.__ferrocadJs`, defined by the ES module the
/// page loads.
#[cfg(target_family = "wasm")]
mod web {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::prelude::wasm_bindgen;
    use wasm_bindgen::{JsCast, JsValue};

    use super::Page;

    /// Every call is `catch`-guarded, so a missing module is a value, not a panic.
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = active, catch)]
        fn js_active() -> Result<bool, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = commands, catch)]
        fn js_commands() -> Result<String, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = evaluate, catch)]
        fn js_evaluate(code: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = runCommand, catch)]
        fn js_run_command(id: &str) -> Result<JsValue, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = onEvent, catch)]
        fn js_on_event(kind: &str, x: i32, y: i32, entity: u32) -> Result<(), JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = onDocumentEvent,
            catch
        )]
        fn js_on_document_event(id: &str, payload: &str) -> Result<(), JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = onViewState,
            catch
        )]
        fn js_on_view_state(state: &str) -> Result<(), JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = stageMeshes, catch)]
        fn js_stage_meshes(have: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = stageMeshesBinary,
            catch
        )]
        fn js_stage_meshes_binary(have: &str) -> Result<JsValue, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = manipulatorSpecs,
            catch
        )]
        fn js_manipulator_specs(request: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = applyInteraction,
            catch
        )]
        fn js_apply_interaction(request: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = manipulatorProbe,
            catch
        )]
        fn js_manipulator_probe(request: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = tool, catch)]
        fn js_tool(name: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = toolEvent,
            catch
        )]
        fn js_tool_event(name: &str, request: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = toolKey, catch)]
        fn js_tool_key(name: &str, key: &str, ctrl: bool) -> Result<bool, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = toolCommand,
            catch
        )]
        fn js_tool_command(name: &str, verb: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = onRecompute, catch)]
        fn js_on_recompute(names: &str) -> Result<(), JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = onDialogAccept,
            catch
        )]
        fn js_on_dialog_accept(token: &str, values: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = onDialogCancel,
            catch
        )]
        fn js_on_dialog_cancel(token: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(js_namespace = ["window", "__ferrocadJs"], js_name = providers, catch)]
        fn js_providers() -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = setProvider,
            catch
        )]
        fn js_set_provider(feature: &str, backend: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = releaseProvider,
            catch
        )]
        fn js_release_provider(feature: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = refreshProvider,
            catch
        )]
        fn js_refresh_provider(feature: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = providerSummary,
            catch
        )]
        fn js_provider_summary(feature: &str) -> Result<String, JsValue>;

        #[wasm_bindgen(
            js_namespace = ["window", "__ferrocadJs"],
            js_name = providerSkin,
            catch
        )]
        fn js_provider_skin(feature: &str) -> Result<String, JsValue>;

        /// The loader's hook: hand the page the host's channels.
        ///
        /// Defined by the page before the module boots (see `www/index.html`). The
        /// call is `catch`-guarded because a page with no loader is still a valid
        /// host: the shell works, and only the addon path is missing.
        #[wasm_bindgen(js_namespace = "window", js_name = __ferrocadInstallKernel, catch)]
        fn js_install_kernel(
            call: &JsValue,
            overlay: &JsValue,
            view: &JsValue,
            dialog: &JsValue,
            dispatch: &JsValue,
        ) -> Result<(), JsValue>;
    }

    /// A page import's `JsValue` as the message this crate reports.
    fn js_error(error: JsValue) -> String {
        format!("{error:?}")
    }

    /// A JS value as the protocol's JSON.
    ///
    /// Only the JSON subset crosses: `null`/`undefined`, booleans, numbers, strings,
    /// arrays and plain objects. An integral number becomes an integer, so a shape
    /// handle's `id` still satisfies the Rust side's `as_u64`.
    fn js_to_json(value: &JsValue) -> Result<serde_json::Value, String> {
        use serde_json::Value as Json;
        if value.is_null() || value.is_undefined() {
            return Ok(Json::Null);
        }
        if let Some(flag) = value.as_bool() {
            return Ok(Json::Bool(flag));
        }
        if let Some(text) = value.as_string() {
            return Ok(Json::String(text));
        }
        if let Some(number) = value.as_f64() {
            const EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
            if number.fract() == 0.0 && number.abs() <= EXACT {
                return Ok(Json::from(number as i64));
            }
            return serde_json::Number::from_f64(number)
                .map(Json::Number)
                .ok_or_else(|| "NaN and infinity are not JSON numbers".to_string());
        }
        if let Some(array) = value.dyn_ref::<js_sys::Array>() {
            let mut items = Vec::with_capacity(array.length() as usize);
            for item in array.iter() {
                items.push(js_to_json(&item)?);
            }
            return Ok(Json::Array(items));
        }
        if value.is_object() {
            let object = value
                .dyn_ref::<js_sys::Object>()
                .ok_or_else(|| "a JS object that is not enumerable".to_string())?;
            let mut map = serde_json::Map::new();
            for key in js_sys::Object::keys(object).iter() {
                let key = key
                    .as_string()
                    .ok_or_else(|| "a request key is not a string".to_string())?;
                let item = js_sys::Reflect::get(object, &JsValue::from_str(&key))
                    .map_err(|error| format!("{error:?}"))?;
                map.insert(key, js_to_json(&item)?);
            }
            return Ok(Json::Object(map));
        }
        Err(format!("a JS value JSON cannot carry: {value:?}"))
    }

    /// The protocol's JSON as a JS value.
    fn value_to_js(value: &serde_json::Value) -> JsValue {
        use serde_json::Value as Json;
        match value {
            Json::Null => JsValue::NULL,
            Json::Bool(flag) => JsValue::from_bool(*flag),
            Json::Number(number) => JsValue::from_f64(number.as_f64().unwrap_or_default()),
            Json::String(text) => JsValue::from_str(text),
            Json::Array(items) => {
                let array = js_sys::Array::new();
                for item in items {
                    array.push(&value_to_js(item));
                }
                array.into()
            }
            Json::Object(map) => {
                let object = js_sys::Object::new();
                for (key, item) in map {
                    let _ =
                        js_sys::Reflect::set(&object, &JsValue::from_str(key), &value_to_js(item));
                }
                object.into()
            }
        }
    }

    /// The browser's page.
    pub struct WebPage;

    impl Page for WebPage {
        fn active(&self) -> Result<bool, String> {
            js_active().map_err(js_error)
        }

        fn commands(&self) -> Result<String, String> {
            js_commands().map_err(js_error)
        }

        fn evaluate(&self, code: &str) -> Result<String, String> {
            js_evaluate(code).map_err(js_error)
        }

        fn run_command(&self, id: &str) -> Result<super::CommandAnswer, String> {
            let answer = js_run_command(id).map_err(js_error)?;
            if let Some(ran) = answer.as_bool() {
                return Ok(super::CommandAnswer::Ran(ran));
            }
            if let Some(text) = answer.as_string() {
                return Ok(super::CommandAnswer::Outcome(text));
            }
            Err("runCommand must answer a boolean or JSON text".to_string())
        }

        fn on_event(&self, kind: &str, x: i32, y: i32, entity: u32) -> Result<(), String> {
            js_on_event(kind, x, y, entity).map_err(js_error)
        }

        fn on_document_event(&self, id: &str, payload: &str) -> Result<(), String> {
            js_on_document_event(id, payload).map_err(js_error)
        }

        fn on_recompute(&self, names: &str) -> Result<(), String> {
            js_on_recompute(names).map_err(js_error)
        }

        fn on_view_state(&self, state: &str) -> Result<(), String> {
            js_on_view_state(state).map_err(js_error)
        }

        fn stage_meshes(&self, have: &str) -> Result<String, String> {
            js_stage_meshes(have).map_err(js_error)
        }

        fn stage_meshes_binary(&self, have: &str) -> Result<Option<Vec<u8>>, String> {
            let value = match js_stage_meshes_binary(have) {
                Ok(value) => value,
                // A JS-only page has no `stageMeshesBinary`; the JSON path handles it.
                Err(error) => {
                    log::debug!("ferrocad js: stageMeshesBinary: {error:?}");
                    return Ok(None);
                }
            };
            // `null` is "no binary hook". A present hook that stages nothing answers the
            // codec's empty frame (9 bytes), which decodes to `[]` — not a JSON fallback.
            if value.is_null() || value.is_undefined() {
                return Ok(None);
            }
            let bytes: js_sys::Uint8Array = value.unchecked_into();
            Ok(Some(bytes.to_vec()))
        }

        fn manipulator_specs(&self, request: &str) -> Result<String, String> {
            js_manipulator_specs(request).map_err(js_error)
        }

        fn apply_interaction(&self, request: &str) -> Result<String, String> {
            js_apply_interaction(request).map_err(js_error)
        }

        fn manipulator_probe(&self, request: &str) -> Result<String, String> {
            js_manipulator_probe(request).map_err(js_error)
        }

        fn tool(&self, name: &str) -> Result<String, String> {
            js_tool(name).map_err(js_error)
        }

        fn tool_event(&self, name: &str, request: &str) -> Result<String, String> {
            js_tool_event(name, request).map_err(js_error)
        }

        fn tool_key(&self, name: &str, key: &str, ctrl: bool) -> Result<bool, String> {
            js_tool_key(name, key, ctrl).map_err(js_error)
        }

        fn tool_command(&self, name: &str, verb: &str) -> Result<String, String> {
            js_tool_command(name, verb).map_err(js_error)
        }

        fn dialog_accept(&self, token: &str, values: &str) -> Result<String, String> {
            js_on_dialog_accept(token, values).map_err(js_error)
        }

        fn dialog_cancel(&self, token: &str) -> Result<String, String> {
            js_on_dialog_cancel(token).map_err(js_error)
        }

        fn providers(&self) -> Result<String, String> {
            js_providers().map_err(js_error)
        }

        fn set_provider(&self, feature: &str, backend: &str) -> Result<String, String> {
            js_set_provider(feature, backend).map_err(js_error)
        }

        fn release_provider(&self, feature: &str) -> Result<String, String> {
            js_release_provider(feature).map_err(js_error)
        }

        fn refresh_provider(&self, feature: &str) -> Result<String, String> {
            js_refresh_provider(feature).map_err(js_error)
        }

        fn provider_summary(&self, feature: &str) -> Result<String, String> {
            js_provider_summary(feature).map_err(js_error)
        }

        fn provider_skin(&self, feature: &str) -> Result<String, String> {
            js_provider_skin(feature).map_err(js_error)
        }

        /// The page owns the functions for the session, so the JS values are handed
        /// over rather than Rust handles kept: dropping a `Closure` frees it, which
        /// would leave the page's `ferrocad.call` dangling.
        fn install_kernel(&self, kernel: super::Kernel) -> Result<(), String> {
            let call = Closure::<dyn Fn(String) -> String>::new(move |request: String| {
                (kernel.call)(request)
            });
            let overlay = Closure::<dyn Fn(String) -> String>::new(move |spec: String| {
                (kernel.overlay)(spec)
            });
            let view = Closure::<dyn Fn(String) -> String>::new(move |request: String| {
                (kernel.view)(request)
            });
            let dialog =
                Closure::<dyn Fn(String) -> String>::new(move |spec: String| (kernel.dialog)(spec));
            let dispatch = Closure::<dyn Fn(JsValue) -> JsValue>::new(move |request: JsValue| {
                let request = match js_to_json(&request) {
                    Ok(request) => request,
                    Err(error) => {
                        return value_to_js(&serde_json::json!({
                            "ok": false,
                            "version": ferrocad_shell_api::document_api::PROTOCOL_VERSION,
                            "error": error,
                        }));
                    }
                };
                value_to_js(&(kernel.dispatch)(request))
            });
            js_install_kernel(
                &call.into_js_value(),
                &overlay.into_js_value(),
                &view.into_js_value(),
                &dialog.into_js_value(),
                &dispatch.into_js_value(),
            )
            .map_err(js_error)?;
            // The generated facade attaches to the object the page just installed.
            // A page without a kernel has nothing to attach to, and its refusal is
            // the one to report, so the eval comes after that check.
            js_sys::eval(super::FACADE)
                .map(|_| ())
                .map_err(|error| format!("the JS facade: {error:?}"))
        }
    }
}

/// `performance.now()` in the browser; `0.0` on a native build.
///
/// The timing is opt-in (the browser's `?stage-timing` flag) and is the measurement for
/// condition 2 of the browser rule, so it must bracket the decode only.
#[cfg(target_family = "wasm")]
fn stage_clock() -> f64 {
    use wasm_bindgen::{JsCast, JsValue};

    let global = js_sys::global();
    let performance = js_sys::Reflect::get(&global, &JsValue::from_str("performance"));
    performance
        .ok()
        .and_then(|performance| {
            let now =
                js_sys::Reflect::get(&performance, &JsValue::from_str("now")).ok()?;
            let now = now.dyn_into::<js_sys::Function>().ok()?;
            now.call0(&performance).ok()?.as_f64()
        })
        .unwrap_or(0.0)
}

#[cfg(not(target_family = "wasm"))]
fn stage_clock() -> f64 {
    0.0
}

/// Publish one decode sample to `window.__ferrocadStageTiming` and the console.
///
/// The slot is an **array** of `{ ms, rows, bytes, format }`: a harness loads the page
/// once with the binary path and once with `?force-json`, and reads both formats from
/// the same page. A human reads the console line.
#[cfg(target_family = "wasm")]
fn report_stage_timing(ms: f64, rows: usize, bytes: usize, format: &str) {
    use wasm_bindgen::{JsCast, JsValue};

    let global = js_sys::global();
    let timing = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&timing, &JsValue::from_str("ms"), &JsValue::from_f64(ms));
    let _ = js_sys::Reflect::set(
        &timing,
        &JsValue::from_str("rows"),
        &JsValue::from_f64(rows as f64),
    );
    let _ = js_sys::Reflect::set(
        &timing,
        &JsValue::from_str("bytes"),
        &JsValue::from_f64(bytes as f64),
    );
    let _ = js_sys::Reflect::set(
        &timing,
        &JsValue::from_str("format"),
        &JsValue::from_str(format),
    );

    let key = JsValue::from_str("__ferrocadStageTiming");
    let log = match js_sys::Reflect::get(&global, &key) {
        Ok(value) if value.is_array() => value,
        _ => {
            let array = js_sys::Array::new();
            let _ = js_sys::Reflect::set(&global, &key, &array);
            JsValue::from(array)
        }
    };
    let log: js_sys::Array = log.unchecked_into();
    log.push(&JsValue::from(timing));

    if let Ok(console) = js_sys::Reflect::get(&global, &JsValue::from_str("console")) {
        if let Ok(log) = js_sys::Reflect::get(&console, &JsValue::from_str("log")) {
            if let Ok(log) = log.dyn_into::<js_sys::Function>() {
                let message = format!(
                    "ferrocad stage_meshes decode: {ms:.3} ms ({rows} rows, {bytes} B, {format})"
                );
                let _ = log.call1(&console, &JsValue::from_str(&message));
            }
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn report_stage_timing(_ms: f64, _rows: usize, _bytes: usize, _format: &str) {}

#[cfg(target_family = "wasm")]
pub use web::WebPage;

/// The desktop page: the same contract, over an embedded QuickJS.
#[cfg(feature = "desktop")]
pub mod desktop;

#[cfg(feature = "desktop")]
pub use desktop::EnginePage;
