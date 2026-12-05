//! The desktop's engine: the composition the shell installs.
//!
//! [`engine`] is one `AppBackend` — [`DocumentBackend`] over the process-wide document
//! registry, with [`PythonScriptHost`] as its script half — so a document question is
//! answered in Rust and a scripting question through [`crate::python`].
//!
//! [`install_kernel`] is the other half of the composition: it registers the geometry
//! kernel *before* the interpreter can, so a `Part` call and the model tree share the
//! one the host selected (`--geometry-backend=wasm|native`).
//!
//! This module used to hold `PythonAppBackend`, which answered *every* method through
//! the interpreter. B5 of `docs/project/tasks/backend-parity.md` retired it: the
//! composition answers the same surface, in one core, and the harnesses that relied on
//! the legacy type now link the bindings instead.

use pyo3::prelude::{PyAnyMethods, Python};

use ferrocad_shell_api::Runtime;
use ferrocad_shell_api::app::AppBackend;
use ferrocad_shell_doc::DocumentBackend;
use gpui::App;

use crate::script_host::PythonScriptHost;
use crate::settings::PythonSettings;

/// Register the geometry kernel this boot selected, before anything can register
/// another one.
///
/// `ferrocad_part::register` keeps the **first** backend, and the Python `Part`
/// binding registers linked OCCT lazily on its first call. Running this before
/// `python::configure` is what lets the sandboxed kernel win: otherwise the first
/// script that calls `Part.makeBox` would pin the process to native OCCT.
///
/// A build without the `part` feature has no kernel to install, and a wasm build has
/// the kernel linked into its own module, so both are no-ops.
///
/// `choice` is `--geometry-backend=`; `None` consults `FERROCAD_GEOMETRY_BACKEND`, then
/// defaults to the WIT component.
pub fn install_kernel(choice: Option<ferrocad_shell_api::GeometryKernel>) {
    #[cfg(all(feature = "part", not(target_family = "wasm")))]
    ferrocad_shell_rust::install_kernel(choice);
    #[cfg(not(all(feature = "part", not(target_family = "wasm"))))]
    let _ = choice;
}

/// The document half this build composes.
///
/// A build with the `part` feature plugs `ferrocad_shell_rust`'s [`PartEngine`] into
/// the kernel-free backend; without it the backend boots an empty sample and draws
/// no stored shape. The editions that link the Part workbench enable the feature
/// (`ferrocad/part`); the base app and the toy edition do not, which is what keeps
/// their dependency closure free of the kernel.
fn document_half() -> DocumentBackend {
    #[cfg(feature = "part")]
    {
        ferrocad_shell_rust::PartEngine::shared_backend()
    }
    #[cfg(not(feature = "part"))]
    {
        DocumentBackend::from_shared_registry()
    }
}

/// Install the composed backend as this app's engine.
///
/// The desktop is one `AppBackend`: the Rust document half over the process-wide
/// registry, with the embedded interpreter as its script half. Both halves see the
/// same document, which is what makes `FreeCAD.ActiveDocument` in a workbench and
/// the model tree in the window the same object.
///
/// Call after `python::configure` and before `Shell::boot`.
pub fn install(cx: &mut App) {
    install_composed(cx, &[Runtime::Cpython], &[]);
}

/// Install the composition for one scripting configuration.
///
/// A configuration this build cannot serve is reported and replaced by [`Runtime::Plain`],
/// the same way the browser falls back: a scripting surface that cannot start must not
/// cost the window.
pub fn install_with(cx: &mut App, runtime: Runtime) {
    install_composed(cx, &[runtime], &[]);
}

/// [`install_with`] plus the wasm bundles to load beside it.
pub fn install_composed(cx: &mut App, runtimes: &[Runtime], addons: &[std::path::PathBuf]) {
    install_kernel(None);
    match compose_all(runtimes, addons) {
        Ok(backend) => ferrocad_shell_core::app::install_backend(cx, backend),
        Err(error) => {
            eprintln!("ferrocad: {error}");
            eprintln!(
                "ferrocad: continuing without a script half; the document half answers alone"
            );
            let plain = document_half().with_settings_backend(Box::new(PythonSettings));
            ferrocad_shell_core::app::install_backend(cx, Box::new(plain));
        }
    }
}

/// Compose the backend for one scripting configuration.
pub fn compose(runtime: Runtime) -> Result<Box<dyn AppBackend>, String> {
    compose_with(runtime, &[])
}

/// [`compose`] with sandboxed wasm workbenches loaded beside the script half.
///
/// `Plain` and `Cpython` are what this crate always links. `Pywasm` and `Js` are halves a
/// build opts into; the bundles behind `addons` are a third. `Err` is a request this build
/// cannot serve, not a failure — [`install_composed`] falls back to the document half. An
/// addon that will not load is logged and skipped, because one broken workbench must not
/// cost the window.
pub fn compose_with(
    runtime: Runtime,
    addons: &[std::path::PathBuf],
) -> Result<Box<dyn AppBackend>, String> {
    compose_all(&[runtime], addons)
}

/// Compose a **chain** of script halves, the first of which is the primary (B8c).
///
/// The list has to name one host per language: `cpython,pywasm` is refused here as well as
/// at the parser, so a caller that builds the list by hand cannot bypass the rule.
/// `plain` in a list with anything else is refused for the same reason — it is the absence
/// of a host. `Err` is a request this build cannot serve, not a failure.
pub fn compose_all(
    runtimes: &[Runtime],
    addons: &[std::path::PathBuf],
) -> Result<Box<dyn AppBackend>, String> {
    Runtime::validate_list(runtimes)?;
    let (hosts, installed, skipped) = script_for_all(runtimes);
    // A language the mod set declares and this build has no engine for is a packaging
    // gap, not a contradiction: the mods name the hosts they want (B9a) and the edition
    // grants what it can (B10b). Dropping the whole composition here took the halves
    // that *do* exist with it — the editions used to build without the `js` feature while
    // `mods/` ships an `InitGui.js`, so `cargo run -p ferrocad_parametric` installed no
    // script half at all: no workbench loaded, and the header listed only the providers
    // the document half knows. (The editions now default to `cpython,js`; the skip rule
    // still covers a hand-written `--script-host` that names an engine this build lacks.)
    //
    // With nothing installable the composition is still a refusal, and it is the first
    // member's error that is returned: that is the actionable one (`--features js`), and
    // `install_composed` reports it before falling back to the document half.
    if hosts.is_empty() && !skipped.is_empty() {
        return Err(skipped.into_iter().next().unwrap_or_default());
    }
    for error in &skipped {
        eprintln!("ferrocad: {error}");
    }
    if !skipped.is_empty() {
        eprintln!(
            "ferrocad: continuing with the script halves this build has: {}",
            installed.join(", ")
        );
    }
    let script = with_addons(hosts, addons)?;

    let mut backend = document_half().with_settings_backend(Box::new(PythonSettings));
    if let Some(script) = script {
        backend = backend.with_script_host(script);
    }
    Ok(Box::new(backend))
}

/// The script halves `runtimes` names, in the order it named them; `Plain` adds none.
///
/// The second value names the halves that were built, for the line that says what to
/// expect; the third is the runtimes this build cannot serve (an engine behind a feature
/// that is off), which the caller reports and skips.
fn script_for_all(
    runtimes: &[Runtime],
) -> (
    Vec<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>>,
    Vec<&'static str>,
    Vec<String>,
) {
    let mut hosts = Vec::new();
    let mut installed = Vec::new();
    let mut skipped = Vec::new();
    for runtime in runtimes {
        match script_for(*runtime) {
            Ok(Some(host)) => {
                hosts.push(host);
                installed.push(runtime.id());
            }
            Ok(None) => {}
            Err(error) => skipped.push(error),
        }
    }
    (hosts, installed, skipped)
}

/// The script half one configuration names, if it names one.
fn script_for(
    runtime: Runtime,
) -> Result<Option<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>>, String> {
    Ok(match runtime {
        Runtime::Plain => None,
        Runtime::Cpython => Some(Box::new(PythonScriptHost)),
        Runtime::Pywasm => Some(pywasm()?),
        Runtime::Js => Some(js_page()?),
    })
}

/// Wrap the halves in the addon composition, when there is anything to compose.
///
/// One half and no bundles is installed directly, so the common configuration does not pay
/// for the chain; anything else becomes a [`HostChain`](ferrocad_shell_api::HostChain),
/// whose first half is the primary.
fn with_addons(
    hosts: Vec<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>>,
    addons: &[std::path::PathBuf],
) -> Result<Option<Box<dyn ferrocad_shell_api::ScriptHost>>, String> {
    if addons.is_empty() {
        return Ok(install_directly(hosts));
    }

    #[cfg(feature = "addons")]
    {
        // A path may be a directory of workbenches (`<dir>/<Name>/addon.wasm`) or one
        // bundle file, so `--addons mods` and `--addons mods/toy/addon.wasm` both work.
        let mut bundles = Vec::new();
        for path in addons {
            if path.is_dir() {
                bundles.extend(ferrocad_shell_wasm::packs(std::slice::from_ref(path)));
            } else {
                bundles.push(path.clone());
            }
        }
        if bundles.is_empty() {
            eprintln!(
                "ferrocad: no wasm addons under {}; the script half runs alone",
                addons
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            return Ok(install_directly(hosts));
        }

        // The bundles reach the same registry the document half answers from, so an
        // addon's `create` lands in the tree beside a CPython edit — and the document API is
        // given a sink, so the **primary** hears about that edit exactly as it hears
        // about the shell's own.
        use std::sync::Arc;

        let hosts: Vec<Arc<dyn ferrocad_shell_api::ScriptHost + Send + Sync>> =
            hosts.into_iter().map(Arc::from).collect();
        let document: Arc<dyn ferrocad_shell_api::DocumentApi> = match hosts.first() {
            Some(script) => Arc::new(ferrocad_doc_api::DocApi::with_events(
                ferrocad_shell_wasm::announce_to(Arc::clone(script)),
            )),
            None => Arc::new(ferrocad_doc_api::DocApi::new()),
        };
        let (host, errors) = ferrocad_shell_wasm::boot_chain(hosts, &bundles, document);
        for error in &errors {
            eprintln!("ferrocad: addon skipped: {error}");
        }
        Ok(Some(Box::new(host)))
    }
    #[cfg(not(feature = "addons"))]
    {
        Err("`--addons` needs a build with the `addons` feature: \
             `cargo run -p ferrocad_parametric --features addons -- --addons mods`"
            .to_string())
    }
}

/// One half is installed directly; several are a chain whose first is the primary.
///
/// No host is no script half: the document half answers alone, which is what
/// `--script-host=plain` means.
fn install_directly(
    hosts: Vec<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>>,
) -> Option<Box<dyn ferrocad_shell_api::ScriptHost>> {
    if hosts.len() <= 1 {
        return hosts
            .into_iter()
            .next()
            .map(|host| host as Box<dyn ferrocad_shell_api::ScriptHost>);
    }
    Some(Box::new(host_chain(hosts)))
}

/// Two or more halves, as one `ScriptHost`.
fn host_chain(
    hosts: Vec<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>>,
) -> ferrocad_shell_api::HostChain {
    use std::sync::Arc;

    let members: Vec<Arc<dyn ferrocad_shell_api::ScriptHost>> = hosts
        .into_iter()
        .map(|host| {
            let shared: Arc<dyn ferrocad_shell_api::ScriptHost + Send + Sync> = Arc::from(host);
            shared as Arc<dyn ferrocad_shell_api::ScriptHost>
        })
        .collect();
    ferrocad_shell_api::HostChain::new(members)
}

/// The desktop's RustPython half: the interpreter on the worker its compiler needs.
#[cfg(feature = "pywasm")]
fn pywasm() -> Result<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>, String> {
    let host = ferrocad_shell_pywasm::threaded::live()
        .map_err(|error| format!("the RustPython thread did not boot: {error}"))?;
    Ok(Box::new(host))
}

#[cfg(not(feature = "pywasm"))]
fn pywasm() -> Result<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>, String> {
    Err("`--script-host=pywasm` needs a build with the `pywasm` feature: \
         `cargo run -p ferrocad_parametric --features pywasm -- --script-host=pywasm`"
        .to_string())
}

/// The desktop's JS page: the same `Page` the browser has, over an embedded QuickJS.
#[cfg(feature = "js")]
fn js_page() -> Result<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>, String> {
    use std::sync::Arc;

    let dirs = crate::python::mods_dirs();
    let page = if dirs.is_empty() {
        ferrocad_shell_js::EnginePage::from_mods_dir()
    } else {
        // The directories the derivation scanned, so the page cannot end up installed but
        // empty because it looked somewhere else (B9a).
        ferrocad_shell_js::EnginePage::new(ferrocad_shell_js::desktop::js_modules(&dirs))
    };
    let page: Arc<dyn ferrocad_shell_js::Page> =
        Arc::new(page.map_err(|error| format!("the JS page did not boot: {error}"))?);
    // The page's own document API announces to the page, as the browser's does, and
    // drives the scripted-recompute loop: a feature's `execute` only requests its
    // callback, so the doorway runs it between passes (the same loop the CPython half
    // runs inside its own `recompute()`).
    let events: Arc<dyn ferrocad_shell_api::DocumentEventSink> =
        Arc::new(ferrocad_shell_js::PageEvents::new(Arc::clone(&page)));
    let document = Arc::new(ferrocad_doc_api::DocApi::with_script_recompute(
        Some(events),
        ferrocad_shell_js::JsScriptHost::recompute_runner(&page),
    ));
    Ok(Box::new(ferrocad_shell_js::JsScriptHost::with_kernel(
        page, document,
    )))
}

#[cfg(not(feature = "js"))]
fn js_page() -> Result<Box<dyn ferrocad_shell_api::ScriptHost + Send + Sync>, String> {
    Err("`--script-host=js` needs a build with the `js` feature: \
         `cargo run -p ferrocad_parametric --features js -- --script-host=js`"
        .to_string())
}

/// The minimal composed engine: the document half with the interpreter behind it and
/// no derived or addon composition.
///
/// Nothing is built here: `bootstrap()` starts the interpreter and adopts the
/// document it creates, so composing the two halves cannot put a sample document in
/// front of the real one. `--check-init` deliberately does **not** use this — it
/// composes the derived set, so a packaging gap in a mod set is caught there.
pub fn engine() -> DocumentBackend {
    document_half().with_script_host(Box::new(PythonScriptHost))
}

/// Build the Python-backed tool `name` through the app script's bridge.
///
/// The bridge is a `ferrocad.stage.Tool` instance; [`ferrocad_stage_py::PyTool`]
/// makes it a native [`ferrocad_stage::Tool`], so the viewport treats it exactly
/// like the Rust tools. A missing facade or bridge is reported as "no such
/// tool" by the caller, never as a panic: a build without the Python stage
/// extension still runs the rest of the shell.
pub(crate) fn python_tool(name: &str) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
    Python::with_gil(|py| {
        let module = py
            .import("ferrocad_shell")
            .map_err(|error| error.to_string())?;
        let object = module
            .getattr("tool_bridge")
            .map_err(|error| error.to_string())?
            .call1((name,))
            .map_err(|error| error.to_string())?;
        let tool = ferrocad_stage_py::extract_tool(py, object.unbind())
            .map_err(|error| error.to_string())?;
        Ok(Box::new(tool) as Box<dyn ferrocad_stage::Tool>)
    })
}

/// Send a session verb (`cancel`/`finish`) to a Python-backed tool.
pub(crate) fn python_tool_command(name: &str, verb: &str) -> bool {
    Python::with_gil(|py| {
        let result = py
            .import("ferrocad_shell")
            .and_then(|module| module.getattr("tool_command"))
            .and_then(|function| function.call1((name, verb)))
            .and_then(|value| value.extract::<bool>());
        match result {
            Ok(handled) => handled,
            Err(error) => {
                eprintln!("ferrocad: python tool {name}/{verb}: {error}");
                false
            }
        }
    })
}
