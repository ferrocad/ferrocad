//! The desktop page: the same `__ferrocadJs` contract, over an embedded QuickJS.
//!
//! The browser's page is an ES module the *page* loads (`www/js-demo.js`, `?js=1`).
//! The desktop has no page, so it supplies one: a module per workbench, found the way
//! the Python side finds `InitGui.py` — `mods/<Name>/InitGui.js` under the same
//! directories ([`discover`], `FERROCAD_MODS_PATH`) — and each module's `install()`
//! is called in name order. A module that only defines `__ferrocadJs` and never edits
//! the document needs nothing else; one that edits it calls `ferrocad.call(request)`,
//! which is the host's one document, exactly as in the browser.
//!
//! **One thread owns the engine.** QuickJS values are tied to their runtime and are
//! not `Send`, so the runtime lives on a worker thread and every [`Page`] call is a
//! job on a channel. Two calls are *queued* rather than answered — viewport events and
//! document events. A document event can be emitted from inside a document API call (an
//! addon's own `create`), i.e. while the engine is running, and answering it there
//! would re-enter the runtime; queueing it delivers the event after the current job
//! instead. Queueing therefore must not wait for the call in flight — see
//! [`EnginePage::jobs`].
//!
//! **No imports yet.** A module is evaluated on its own, so it cannot `import` another
//! file. The browser page's module has no imports either; a resolver is the next step
//! if a workbench wants to split.

// wasm-audit: native-only — this module is behind `ferrocad_shell_js`'s `desktop`
// feature, which no browser build enables; the worker thread is the engine's own.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use rquickjs::function::IntoArgs;
use rquickjs::{Context, FromJs, Function, Module, Object, Runtime};

use super::Page;

/// The page's globals, before any module runs.
///
/// The browser's modules are written against `window`, and they register themselves by
/// defining `window.__ferrocadJs`; both names are the global object here.
const BOOTSTRAP: &str = "globalThis.window = globalThis;";

/// The entry file of a JS workbench, the mirror of the Python side's `InitGui.py`.
pub const ENTRY: &str = "InitGui.js";

/// The JS workbenches under `roots`: `<root>/<Name>/InitGui.js`, in name order.
///
/// A workbench without the entry file is not a JS workbench and is skipped — the same
/// way `InitGui.py` decides it on the Python side. A root may also **be** one workbench
/// (its `InitGui.js` sits directly in it): `--addons mods/Toy` selects that mod alone, and
/// every scanner applies the same rule so the selection cannot mean two things.
pub fn js_modules(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut modules = Vec::new();
    for root in roots {
        if root.join(ENTRY).is_file() {
            modules.push(root.join(ENTRY));
            continue;
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut found: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path().join(ENTRY))
            .filter(|entry| entry.is_file())
            .collect();
        found.sort();
        modules.extend(found);
    }
    modules
}

/// Where to look for workbenches: `FERROCAD_MODS_PATH`, else a `mods/` directory
/// beside the executable or up from the working directory.
///
/// This mirrors `ferrocad_shell_python`'s rule for its `mods/` directory without
/// depending on it: the host that composes an [`EnginePage`] can also pass its own
/// directories to [`js_modules`] and skip this entirely.
pub fn discover() -> Vec<PathBuf> {
    if let Ok(value) = std::env::var("FERROCAD_MODS_PATH") {
        let paths: Vec<PathBuf> = std::env::split_paths(&value).collect();
        if !paths.is_empty() {
            return paths;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("mods"), dir.join("..").join("mods")] {
                if !js_modules(std::slice::from_ref(&candidate)).is_empty() {
                    return vec![candidate];
                }
            }
        }
    }
    if let Ok(mut dir) = std::env::current_dir() {
        loop {
            if !js_modules(std::slice::from_ref(&dir.join("mods"))).is_empty() {
                return vec![dir.join("mods")];
            }
            if !dir.pop() {
                break;
            }
        }
    }
    Vec::new()
}

/// The desktop's page: a QuickJS runtime on its own thread.
pub struct EnginePage {
    /// The queue every call uses, deliberately **outside** the worker field.
    ///
    /// A document event is emitted from inside a document API call, which is to say
    /// while the worker is running a job for some caller. If queueing the event needed
    /// a lock that the waiting caller held, the event would wait for the answer the
    /// caller is waiting for: each side holding what the other needs. `send` takes
    /// `&self` and is thread-safe, so the queue needs no lock at all.
    jobs: Sender<Job>,
    /// The worker, joined when the page is dropped: held for its `Drop`, not read.
    _engine: Engine,
    /// The workbenches this page loaded, in load order.
    modules: Vec<PathBuf>,
}

/// The channel to the engine thread, which is joined when the page is dropped.
struct Engine {
    /// Kept only to close the channel: this is the last sender, so dropping it is what
    /// ends the worker's `recv`.
    keepalive: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

/// One call into the engine. The answer goes back on the job's own channel, so a
/// [`Page`] method blocks only for its own call.
enum Job {
    Active(Sender<Result<bool, String>>),
    Commands(Sender<Result<String, String>>),
    Evaluate(String, Sender<Result<String, String>>),
    RunCommand(String, Sender<Result<super::CommandAnswer, String>>),
    StageMeshes(String, Sender<Result<String, String>>),
    /// The page's declarative handles for one object, as JSON.
    ManipulatorSpecs(String, Sender<Result<String, String>>),
    /// Apply one interaction the page's manipulator produced.
    ApplyInteraction(String, Sender<Result<String, String>>),
    /// The value range the page's kernel accepts for one manipulator.
    ManipulatorProbe(String, Sender<Result<String, String>>),
    /// One of the page's interactive tools, when it has one by this name.
    Tool(String, Sender<Result<String, String>>),
    /// One pointer event for a page tool.
    ToolEvent {
        name: String,
        request: String,
        reply: Sender<Result<String, String>>,
    },
    /// An editing key for a page tool: whether it consumed the key.
    ToolKey {
        name: String,
        key: String,
        ctrl: bool,
        reply: Sender<Result<bool, String>>,
    },
    /// A session verb (`cancel`/`finish`) for a page tool.
    ToolCommand {
        name: String,
        verb: String,
        reply: Sender<Result<String, String>>,
    },
    /// The script's recompute callbacks for one pass.
    Recompute {
        names: String,
        reply: Sender<Result<(), String>>,
    },
    /// Hand the page the host's channels. No reply: the functions are set up and the
    /// call returns, which is all the caller needs to know.
    InstallKernel(super::Kernel),
    /// A dialog the page opened was accepted. The answer is the page's JSON outcome.
    DialogAccept {
        token: String,
        values: String,
        reply: Sender<Result<String, String>>,
    },
    /// A dialog the page opened was cancelled.
    DialogCancel {
        token: String,
        reply: Sender<Result<String, String>>,
    },
    /// The page's provider manifests, as JSON.
    Providers(Sender<Result<String, String>>),
    /// Switch a feature's active provider through the page's registry.
    SetProvider {
        feature: String,
        backend: String,
        reply: Sender<Result<String, String>>,
    },
    /// Deactivate a feature's active provider without selecting another.
    ReleaseProvider {
        feature: String,
        reply: Sender<Result<String, String>>,
    },
    /// Ask the page's active provider to re-read its state.
    RefreshProvider {
        feature: String,
        reply: Sender<Result<String, String>>,
    },
    /// The active provider's summary for a feature.
    ProviderSummary {
        feature: String,
        reply: Sender<Result<String, String>>,
    },
    /// The active provider's WGSL skin.
    ProviderSkin {
        feature: String,
        reply: Sender<Result<String, String>>,
    },
    /// A viewport event. Queued: the shell is drawing, and JS is not allowed to
    /// stall the frame.
    Event {
        kind: String,
        x: i32,
        y: i32,
        entity: u32,
    },
    /// A document event. Queued, because it can arrive from inside a document API call.
    /// A document event the host announces (`document.edited`, …).
    DocumentEvent {
        id: String,
        payload: String,
    },
    /// The shell's presentation state, so an overlay can follow the shared policy.
    ViewState(String, Sender<Result<(), String>>),
}

impl EnginePage {
    /// A page over `modules`, in the order given.
    ///
    /// The modules are loaded and their `install()` called before this returns, so a
    /// broken workbench is an error here rather than four frames later.
    pub fn new(modules: Vec<PathBuf>) -> Result<Self, String> {
        let (jobs, inbox) = mpsc::channel();
        let (ready, booted) = mpsc::channel();
        let loading = modules.clone();
        let thread = std::thread::Builder::new()
            .name("ferrocad-js".to_string())
            .spawn(move || run(loading, inbox, ready))
            .map_err(|error| format!("the JS engine thread did not start: {error}"))?;

        booted
            .recv()
            .map_err(|_| "the JS engine stopped before it booted".to_string())??;

        Ok(Self {
            jobs: jobs.clone(),
            _engine: Engine {
                keepalive: Some(jobs),
                thread: Some(thread),
            },
            modules,
        })
    }

    /// A page whose workbenches are the ones `mods/` yields ([`discover`]).
    pub fn from_mods_dir() -> Result<Self, String> {
        Self::new(js_modules(&discover()))
    }

    /// A page with no modules: `evaluate` works, nothing is registered.
    pub fn empty() -> Result<Self, String> {
        Self::new(Vec::new())
    }

    /// The workbenches this page loaded, in load order.
    pub fn modules(&self) -> &[PathBuf] {
        &self.modules
    }

    /// One call, and its answer.
    fn round_trip<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, String>>) -> Job,
    ) -> Result<T, String> {
        let (reply, answer) = mpsc::channel();
        self.jobs
            .send(make(reply))
            .map_err(|_| "the JS engine is gone".to_string())?;
        answer
            .recv()
            .map_err(|_| "the JS engine is gone".to_string())?
    }

    /// A call with no answer: queued in order behind whatever the engine is doing.
    ///
    /// A closed channel is a page being dropped: the event has nobody left to reach.
    fn fire(&self, make: impl FnOnce() -> Job) {
        let _ = self.jobs.send(make());
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Close the channel *before* joining: the worker leaves `recv` only when the
        // last sender is gone, and this field is that sender.
        drop(self.keepalive.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Page for EnginePage {
    fn active(&self) -> Result<bool, String> {
        self.round_trip(Job::Active)
    }

    fn commands(&self) -> Result<String, String> {
        self.round_trip(Job::Commands)
    }

    fn evaluate(&self, code: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::Evaluate(code.to_string(), reply))
    }

    fn run_command(&self, id: &str) -> Result<super::CommandAnswer, String> {
        self.round_trip(|reply| Job::RunCommand(id.to_string(), reply))
    }

    fn on_event(&self, kind: &str, x: i32, y: i32, entity: u32) -> Result<(), String> {
        self.fire(move || Job::Event {
            kind: kind.to_string(),
            x,
            y,
            entity,
        });
        Ok(())
    }

    fn on_document_event(&self, id: &str, payload: &str) -> Result<(), String> {
        self.fire(move || Job::DocumentEvent {
            id: id.to_string(),
            payload: payload.to_string(),
        });
        Ok(())
    }

    fn on_recompute(&self, names: &str) -> Result<(), String> {
        self.round_trip(|reply| Job::Recompute {
            names: names.to_string(),
            reply,
        })
    }

    fn on_view_state(&self, state: &str) -> Result<(), String> {
        self.round_trip(|reply| Job::ViewState(state.to_string(), reply))
    }

    fn stage_meshes(&self, have: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::StageMeshes(have.to_string(), reply))
    }

    fn manipulator_specs(&self, request: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ManipulatorSpecs(request.to_string(), reply))
    }

    fn apply_interaction(&self, request: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ApplyInteraction(request.to_string(), reply))
    }

    fn manipulator_probe(&self, request: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ManipulatorProbe(request.to_string(), reply))
    }

    fn tool(&self, name: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::Tool(name.to_string(), reply))
    }

    fn tool_event(&self, name: &str, request: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ToolEvent {
            name: name.to_string(),
            request: request.to_string(),
            reply,
        })
    }

    fn tool_key(&self, name: &str, key: &str, ctrl: bool) -> Result<bool, String> {
        self.round_trip(|reply| Job::ToolKey {
            name: name.to_string(),
            key: key.to_string(),
            ctrl,
            reply,
        })
    }

    fn tool_command(&self, name: &str, verb: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ToolCommand {
            name: name.to_string(),
            verb: verb.to_string(),
            reply,
        })
    }

    fn dialog_accept(&self, token: &str, values: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::DialogAccept {
            token: token.to_string(),
            values: values.to_string(),
            reply,
        })
    }

    fn dialog_cancel(&self, token: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::DialogCancel {
            token: token.to_string(),
            reply,
        })
    }

    fn providers(&self) -> Result<String, String> {
        self.round_trip(Job::Providers)
    }

    fn set_provider(&self, feature: &str, backend: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::SetProvider {
            feature: feature.to_string(),
            backend: backend.to_string(),
            reply,
        })
    }

    fn release_provider(&self, feature: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ReleaseProvider {
            feature: feature.to_string(),
            reply,
        })
    }

    fn refresh_provider(&self, feature: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::RefreshProvider {
            feature: feature.to_string(),
            reply,
        })
    }

    fn provider_summary(&self, feature: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ProviderSummary {
            feature: feature.to_string(),
            reply,
        })
    }

    fn provider_skin(&self, feature: &str) -> Result<String, String> {
        self.round_trip(|reply| Job::ProviderSkin {
            feature: feature.to_string(),
            reply,
        })
    }

    fn install_kernel(&self, kernel: super::Kernel) -> Result<(), String> {
        // No reply to wait for: the job is queued like an event.
        self.jobs
            .send(Job::InstallKernel(kernel))
            .map_err(|_| "the JS engine is gone".to_string())
    }
}

/// The engine thread: boot once, then answer jobs until the page is dropped.
fn run(modules: Vec<PathBuf>, inbox: Receiver<Job>, ready: Sender<Result<(), String>>) {
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(format!("QuickJS did not start: {error}")));
            return;
        }
    };
    let context = match Context::full(&runtime) {
        Ok(context) => context,
        Err(error) => {
            let _ = ready.send(Err(format!("QuickJS has no context: {error}")));
            return;
        }
    };

    let booted = context.with(|ctx| {
        ctx.eval::<(), _>(BOOTSTRAP)
            .map_err(|error| describe(&ctx, "the page bootstrap", error))?;
        for path in &modules {
            install(&ctx, path)?;
        }
        Ok(())
    });
    if let Err(error) = booted {
        let _ = ready.send(Err(error));
        return;
    }
    let _ = ready.send(Ok(()));

    while let Ok(job) = inbox.recv() {
        match job {
            Job::Active(reply) => {
                let answer = context.with(|ctx| match page(&ctx) {
                    // A page that never installed itself is simply not available.
                    Err(_) => Ok(false),
                    Ok(page) => {
                        let Ok(function) = page.get::<_, Function>("active") else {
                            return Ok(false);
                        };
                        function
                            .call::<(), bool>(())
                            .map_err(|error| describe(&ctx, "active", error))
                    }
                });
                let _ = reply.send(answer);
            }
            Job::Commands(reply) => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "commands", ())));
            }
            Job::Evaluate(code, reply) => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "evaluate", (code,))));
            }
            Job::RunCommand(id, reply) => {
                let _ = reply.send(context.with(|ctx| -> Result<super::CommandAnswer, String> {
                    let answer: rquickjs::Value =
                        call_page(&ctx, "runCommand", (id,))?;
                    if let Some(ran) = answer.as_bool() {
                        return Ok(super::CommandAnswer::Ran(ran));
                    }
                    if answer.is_string() {
                        let text: String = answer
                            .get()
                            .map_err(|error| describe(&ctx, "runCommand", error))?;
                        return Ok(super::CommandAnswer::Outcome(text));
                    }
                    Err("runCommand must answer a boolean or JSON text".to_string())
                }));
            }
            Job::StageMeshes(have, reply) => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "stageMeshes", (have,))));
            }
            Job::ManipulatorSpecs(request, reply) => {
                let _ =
                    reply.send(context.with(|ctx| call_page(&ctx, "manipulatorSpecs", (request,))));
            }
            Job::ApplyInteraction(request, reply) => {
                let _ =
                    reply.send(context.with(|ctx| call_page(&ctx, "applyInteraction", (request,))));
            }
            Job::ManipulatorProbe(request, reply) => {
                let _ =
                    reply.send(context.with(|ctx| call_page(&ctx, "manipulatorProbe", (request,))));
            }
            Job::Tool(name, reply) => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "tool", (name,))));
            }
            Job::ToolEvent {
                name,
                request,
                reply,
            } => {
                let _ = reply
                    .send(context.with(|ctx| call_page(&ctx, "toolEvent", (name, request))));
            }
            Job::ToolKey {
                name,
                key,
                ctrl,
                reply,
            } => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "toolKey", (name, key, ctrl))));
            }
            Job::ToolCommand {
                name,
                verb,
                reply,
            } => {
                let _ = reply
                    .send(context.with(|ctx| call_page(&ctx, "toolCommand", (name, verb))));
            }
            Job::Recompute { names, reply } => {
                // A page with no `onRecompute` is silent: its features stay parked.
                let _ =
                    reply.send(context.with(|ctx| call_optional(&ctx, "onRecompute", (names,))));
            }
            Job::DialogAccept {
                token,
                values,
                reply,
            } => {
                let _ = reply
                    .send(context.with(|ctx| call_page(&ctx, "onDialogAccept", (token, values))));
            }
            Job::DialogCancel { token, reply } => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "onDialogCancel", (token,))));
            }
            Job::Providers(reply) => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "providers", ())));
            }
            Job::SetProvider {
                feature,
                backend,
                reply,
            } => {
                let _ = reply
                    .send(context.with(|ctx| call_page(&ctx, "setProvider", (feature, backend))));
            }
            Job::ReleaseProvider { feature, reply } => {
                let _ =
                    reply.send(context.with(|ctx| call_page(&ctx, "releaseProvider", (feature,))));
            }
            Job::RefreshProvider { feature, reply } => {
                let _ =
                    reply.send(context.with(|ctx| call_page(&ctx, "refreshProvider", (feature,))));
            }
            Job::ProviderSummary { feature, reply } => {
                let _ =
                    reply.send(context.with(|ctx| call_page(&ctx, "providerSummary", (feature,))));
            }
            Job::ProviderSkin { feature, reply } => {
                let _ = reply.send(context.with(|ctx| call_page(&ctx, "providerSkin", (feature,))));
            }
            Job::InstallKernel(kernel) => {
                let installed = context.with(|ctx| -> Result<(), String> {
                    let object = Object::new(ctx.clone())
                        .map_err(|error| describe(&ctx, "the kernel", error))?;
                    for (name, sink) in [
                        ("call", kernel.call),
                        ("overlay", kernel.overlay),
                        ("view", kernel.view),
                        ("dialog", kernel.dialog),
                    ] {
                        let function = Function::new(ctx.clone(), move |text: String| -> String {
                            sink(text)
                        })
                        .map_err(|error| describe(&ctx, name, error))?;
                        object
                            .set(name, function)
                            .map_err(|error| describe(&ctx, name, error))?;
                    }
                    ctx.globals()
                        .set("ferrocad", object)
                        .map_err(|error| describe(&ctx, "the kernel", error))?;
                    // The generated facade hangs off that object; the page's addons
                    // reach it as `ferrocad.doc` / `.Part` / `.Mesh`. QuickJS has no
                    // value path, so the facade goes over `call` + JSON here.
                    ctx.eval::<(), _>(crate::FACADE)
                        .map_err(|error| describe(&ctx, "the JS facade", error))
                });
                if let Err(error) = installed {
                    log::error!("ferrocad js: {error}");
                }
            }
            Job::Event { kind, x, y, entity } => {
                let answer =
                    context.with(|ctx| call_optional(&ctx, "onEvent", (kind, x, y, entity)));
                if let Err(error) = answer {
                    log::debug!("ferrocad js: onEvent: {error}");
                }
            }
            Job::DocumentEvent { id, payload } => {
                let answer =
                    context.with(|ctx| call_optional(&ctx, "onDocumentEvent", (id, payload)));
                if let Err(error) = answer {
                    log::debug!("ferrocad js: onDocumentEvent: {error}");
                }
            }
            Job::ViewState(state, reply) => {
                let _ =
                    reply.send(context.with(|ctx| call_optional(&ctx, "onViewState", (state,))));
            }
        }
    }
}

/// Evaluate one workbench module and call its `install()`.
fn install(ctx: &rquickjs::Ctx<'_>, path: &Path) -> Result<(), String> {
    let source = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let name = path.display().to_string();

    // ES module evaluation is a promise even when the module imports nothing, so the
    // module is declared first (to keep the namespace), evaluated, and the job queue
    // driven until it settles.
    let module = Module::declare(ctx.clone(), name.clone(), source)
        .map_err(|error| describe(ctx, &name, error))?;
    let (module, settled) = module.eval().map_err(|error| describe(ctx, &name, error))?;
    settled
        .finish::<()>()
        .map_err(|error| describe(ctx, &format!("{name} did not settle"), error))?;

    let install: Function = module
        .get("install")
        .map_err(|error| describe(ctx, &format!("{name}: install()"), error))?;
    install
        .call::<(), ()>(())
        .map_err(|error| describe(ctx, &format!("{name}: install()"), error))
}

/// The page object a module installed.
fn page<'js>(ctx: &rquickjs::Ctx<'js>) -> Result<Object<'js>, String> {
    ctx.globals()
        .get::<_, Object>("__ferrocadJs")
        .map_err(|_| "no __ferrocadJs: no workbench ran install()".to_string())
}

/// Call one of the page's functions and decode its answer.
fn call_page<'js, A, R>(ctx: &rquickjs::Ctx<'js>, name: &str, args: A) -> Result<R, String>
where
    A: IntoArgs<'js>,
    R: FromJs<'js>,
{
    let page = page(ctx)?;
    let function: Function = page
        .get(name)
        .map_err(|_| format!("the page has no {name}"))?;
    function
        .call::<A, R>(args)
        .map_err(|error| describe(ctx, name, error))
}

/// Call a page function that may not be installed: a page with no hook is silent.
fn call_optional<'js, A>(ctx: &rquickjs::Ctx<'js>, name: &str, args: A) -> Result<(), String>
where
    A: IntoArgs<'js>,
{
    let page = page(ctx)?;
    let Ok(function) = page.get::<_, Function>(name) else {
        return Ok(());
    };
    function
        .call::<A, ()>(args)
        .map_err(|error| describe(ctx, name, error))
}

/// An error as the workbench's author needs to see it: the message and the stack when
/// the runtime threw.
fn describe(ctx: &rquickjs::Ctx<'_>, what: &str, error: rquickjs::Error) -> String {
    if !matches!(error, rquickjs::Error::Exception) {
        return format!("{what}: {error}");
    }
    let caught = ctx.catch();
    match caught.as_exception() {
        Some(exception) => {
            let message = exception.message().unwrap_or_default();
            match exception.stack() {
                Some(stack) => format!("{what}: {message}\n{stack}"),
                None => format!("{what}: {message}"),
            }
        }
        None => format!("{what}: {caught:?}"),
    }
}

#[cfg(test)]
mod facade {
    //! The generated facade on its own: a page that has the value form, and one whose
    //! document refuses. The end-to-end path (a real `EnginePage` plus a kernel) is
    //! `tests/desktop.rs`; these drive the script with a `ferrocad` object the test
    //! writes, so the `dispatch` branch — which QuickJS's kernel does not install — is
    //! covered too.

    use rquickjs::{Context, Runtime};

    /// Evaluate `script` in a fresh context after the facade is installed, and answer
    /// the string the script's own last expression converts to.
    fn run(setup: &str, script: &str) -> String {
        let runtime = Runtime::new().expect("QuickJS starts");
        let context = Context::full(&runtime).expect("a context");
        context.with(|ctx| {
            ctx.eval::<(), _>(setup).expect("the page's ferrocad");
            ctx.eval::<(), _>(crate::FACADE).expect("the facade installs");
            ctx.eval::<String, _>(script).expect("the probe runs")
        })
    }

    #[test]
    fn a_value_host_gets_the_request_as_a_value() {
        let seen = run(
            r#"
            globalThis.seen = [];
            globalThis.ferrocad = {
              call: function () { throw new Error("the facade used the text form"); },
              dispatch: function (request) {
                seen.push(request);
                return { ok: true, result: { shape: { $: "shape", id: 7 } } };
              },
            };
            "#,
            r#"JSON.stringify(ferrocad.Part.makeBox(1, 2, 3).shape) + "|" +
               JSON.stringify(seen[0])"#,
        );
        let (answer, request) = seen.split_once('|').expect("two halves");
        assert_eq!(answer, r#"{"$":"shape","id":7}"#);
        let request: serde_json::Value = serde_json::from_str(request).unwrap();
        assert_eq!(request["namespace"], "part");
        assert_eq!(request["call"], "makeBox");
        assert_eq!(request["length"], 1);
        assert_eq!(request["height"], 3);
        // An argument the caller left out is omitted, so the verb's default applies.
        assert!(request.get("base").is_none(), "{request}");
    }

    #[test]
    fn a_refusal_is_the_hosts_error() {
        let message = run(
            r#"
            globalThis.ferrocad = {
              call: function (request) { return JSON.stringify({ ok: false, error: "read-only host" }); },
            };
            "#,
            r#"(function () {
                 try { ferrocad.doc.set("Box", "Length", 40); return "no throw"; }
                 catch (error) { return error.message; }
               })()"#,
        );
        assert_eq!(message, "read-only host");
    }

    #[test]
    fn a_page_without_the_kernel_gets_no_facade() {
        let kind = run(
            "globalThis.ferrocad = { dispatch: function () { return { ok: true }; } };",
            "typeof ferrocad.Part",
        );
        assert_eq!(kind, "undefined");
    }
}
