//! Embedded-CPython bridge for the app shell.
//!
//! The shell never touches the document model directly: like a workbench, it
//! goes through the public `FreeCAD` Python API. This module boots the
//! interpreter, puts the app's script directories on `sys.path`, and marshals
//! small JSON payloads across the boundary.
//!
//! The Python *scripts* are not part of this library. The importing app declares
//! them through [`configure`] (from its `HostConfig`): the module to boot and the
//! directories to search. This mirrors FreeCAD, where the interpreter belongs to
//! the application but the workbench (`Mod/`) scripts ship with the distribution.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pyo3::prelude::*;
use pyo3::types::{PyAnyMethods, PyBytes, PyBytesMethods, PyDict, PyDictMethods};
use serde::Deserialize;

use ferrocad_inventor::{Directives, Event, Hit, Scene};
use ferrocad_shell_core::commands::{CommandInfo, CommandOutcome};
use ferrocad_shell_core::display::{StageMesh, Tessellation};
use ferrocad_shell_core::selection::SelectionItem;
use ferrocad_shell_core::view::ViewState;
use ferrocad_types::Vector3;

// The view models themselves are shell data, not bridge data: they live in the
// platform-neutral core so a Rust backend can return the same shapes. Re-exported
// here because `ferrocad_shell_python::python::PropRow` is part of the public surface.
pub use ferrocad_shell_core::types::{
    ApplyResult, AxisSummary, Bootstrap, DocumentNode, EvalResult, GpuPreferenceOutcome,
    GridProvider, GridSummary, ObjectNode, OpenedDocument, PropRow, ProviderFeature, ProviderSkin,
    SampleInfo, SelectionRequest, SetResult, VisibilityOutcome, WorkbenchError, WorkbenchReport,
};

/// The Python module the shell boots and then calls. It is the app's script, so
/// the library ships no copy; [`configure`] sets it before boot.
static ENTRY_MODULE: OnceLock<String> = OnceLock::new();

/// Extra `sys.path` entries supplied by the app (its startup scripts and mods).
static APP_PATHS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// Workbench (`mods/`) directories scanned at boot.
static MODS_PATHS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// The document `--open` asked for, if any. Applied by [`open_startup_document`].
static STARTUP_DOCUMENT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Whether the shell is a GUI (`FreeCAD.GuiUp`). Set by [`configure`].
static GUI: OnceLock<bool> = OnceLock::new();

/// Configure the app side of the boundary, before boot.
///
/// `entry_module` must expose the shell's data functions (`bootstrap`,
/// `model_tree`, `properties`, `set_property`, `evaluate`) and the viewport
/// functions (`stage_meshes`, `interaction`, `commands`, `run_command`).
/// `python_paths` are the app's script and mod directories, added to `sys.path`.
/// `mods_paths` are the workbench directories scanned for `Init.py`/`InitGui.py`.
/// `gui` sets `FreeCAD.GuiUp`: true for the app window, false for `--check-init`
/// and headless tests.
pub fn configure(entry_module: &str, python_paths: &[PathBuf], mods_paths: &[PathBuf], gui: bool) {
    let _ = ENTRY_MODULE.set(entry_module.to_string());
    let _ = APP_PATHS.set(python_paths.to_vec());
    let _ = MODS_PATHS.set(mods_paths.to_vec());
    let _ = GUI.set(gui);
}

/// Configure the document `--open` should load after bootstrap.
///
/// This is separate from [`configure`] so the many tests that boot the shell
/// directly keep their current four-argument call and never open a file.
pub fn configure_startup_document(path: Option<&Path>) {
    let _ = STARTUP_DOCUMENT.set(path.map(Path::to_path_buf));
}

/// The configured startup document, if any.
pub fn startup_document() -> Option<PathBuf> {
    STARTUP_DOCUMENT.get().cloned().flatten()
}

/// Whether the shell is running as a GUI.
fn gui() -> bool {
    GUI.get().copied().unwrap_or(false)
}

/// The app's entry module.
///
/// Falls back to the base app's development module so the library's own tests can
/// boot without a host; a real app always calls [`configure`].
fn entry_module() -> &'static str {
    ENTRY_MODULE
        .get()
        .map(String::as_str)
        .unwrap_or("ferrocad_shell")
}

/// Locate the `python/` facade directory (the one containing `FreeCAD/`).
///
/// Order: `FERROCAD_PYTHON_PATH`; a directory the host configured explicitly
/// (an extracted embedded payload, say); a loose payload beside the executable
/// (`<dir>/python` or the bundled `<dir>/../python`); then walking up from the
/// current directory, which covers launching from either the workspace root or
/// the crate dir.
pub fn find_python_dir() -> Result<PathBuf, String> {
    if let Ok(path) = std::env::var("FERROCAD_PYTHON_PATH") {
        return Ok(PathBuf::from(path));
    }
    // The host may hand us an extracted payload through `configure`. Only a path
    // that actually holds the facade counts (the same list may hold plain script
    // directories).
    if let Some(paths) = APP_PATHS.get() {
        if let Some(found) = paths.iter().find(|p| is_facade(p)) {
            return Ok(found.clone());
        }
    }
    // A loose payload beside the executable: the bundled layout is
    // `<root>/bin/ferrocad` with `<root>/python`, so check both `<dir>/python`
    // and `<dir>/../python`.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("python"), dir.join("..").join("python")] {
                if is_facade(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    let mut dir = std::env::current_dir().map_err(|e| e.to_string())?;
    loop {
        let candidate = dir.join("python");
        if is_facade(&candidate) {
            return Ok(candidate);
        }
        if !dir.pop() {
            break;
        }
    }
    Err("could not locate the python/ facade directory (set FERROCAD_PYTHON_PATH)".to_string())
}

/// Is `dir` a facade directory, i.e. does it contain `FreeCAD/__init__.py`?
fn is_facade(dir: &std::path::Path) -> bool {
    dir.join("FreeCAD").join("__init__.py").is_file()
}

/// Call a function on the app's entry module with positional string arguments, and
/// return its raw answer.
///
/// This is the one interpreter primitive the script half needs: everything the shell asks
/// for is text in, text out. [`crate::script_host::CpythonRuntime`] is the wrapper that
/// hands it to the shared host.
pub(crate) fn call_raw(function: &str, args: &[&str]) -> Result<String, String> {
    Python::with_gil(|py| -> Result<String, String> {
        let module = py.import(entry_module()).map_err(|e| e.to_string())?;
        let f = module.getattr(function).map_err(|e| e.to_string())?;
        let value = match args {
            [] => f.call0(),
            [one] => f.call1((*one,)),
            many => {
                let tuple = pyo3::types::PyTuple::new(py, many).map_err(|e| e.to_string())?;
                f.call(tuple, None)
            }
        }
        .map_err(|e| e.to_string())?;
        value.extract::<String>().map_err(|e| e.to_string())
    })
}

/// Whether the app's entry module defines `function`.
///
/// The interaction group has one hook the edition owns: the parametric app script
/// exports `add_datum_plane`, while the geometry-free base script does not. Asking
/// first is what lets a build without it fall through to the document half's answer
/// instead of surfacing an `AttributeError`.
pub(crate) fn has_function(function: &str) -> bool {
    Python::with_gil(|py| {
        py.import(entry_module())
            .and_then(|module| module.hasattr(function))
            .unwrap_or(false)
    })
}

/// Call a function on the app's entry module that returns JSON, and decode it.
fn call_json<T: for<'de> Deserialize<'de>>(func: &str, arg: Option<&str>) -> Result<T, String> {
    let raw = match arg {
        Some(arg) => call_raw(func, &[arg]),
        None => call_raw(func, &[]),
    }?;
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

/// Boot the interpreter: add `python/` to `sys.path`, import the shell helpers
/// and create the sample document.
pub fn bootstrap() -> Result<Bootstrap, String> {
    let dir = find_python_dir()?;
    let dir = dir.to_string_lossy().into_owned();
    let app: Vec<String> = APP_PATHS
        .get()
        .map(|paths| {
            paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let raw = Python::with_gil(|py| -> Result<String, String> {
        let sys = py.import("sys").map_err(|e| e.to_string())?;
        let path = sys.getattr("path").map_err(|e| e.to_string())?;
        // A duplicate entry is harmless; inserting unconditionally is simplest.
        // The app's directories go first, then the facade directory.
        for p in app.iter().rev() {
            path.call_method1("insert", (0, p.as_str()))
                .map_err(|e| e.to_string())?;
        }
        path.call_method1("insert", (0, dir.as_str()))
            .map_err(|e| e.to_string())?;

        // The one `Part` class set over the geometry doorway (`python/_part_shared.py`),
        // installed as `Part._shared` the way the browser runtime installs it. A
        // composition without the Part workbench has no `Part` at all, which is the
        // only case that skips; once `Part` is built in, a missing `_part_shared` is a
        // packaging error and must fail the boot rather than leave a script with the
        // native classes and no way to tell.
        match py.import("Part") {
            Ok(part) => {
                let shared = py.import("_part_shared").map_err(|error| {
                    format!("Part is built in but `_part_shared` did not import: {error}")
                })?;
                // One hook for the class set: it sets `Part._shared` and fills any class
                // name the module does not define (the native ones today, none after the
                // migration), so the host does not re-state the rule.
                shared
                    .getattr("install")
                    .and_then(|install| install.call1((&part,)))
                    .map_err(|e| e.to_string())?;
                sys.getattr("modules")
                    .and_then(|modules| {
                        modules.call_method1("__setitem__", ("Part._shared", &shared))
                    })
                    .map_err(|e| e.to_string())?;
            }
            Err(error)
                if error.is_instance_of::<pyo3::exceptions::PyModuleNotFoundError>(py) => {}
            Err(error) => return Err(error.to_string()),
        }

        // The one `Mesh`/`MeshPart` set over the mesh doorway (`python/_mesh_shared.py`).
        // The desktop's `Mesh.Mesh` and `MeshPart.meshFromShape` are still the native
        // ones, so `install` fills only the missing names; the shared class is what a
        // handle read produces and what the browser runs. A composition without the Mesh
        // workbench has no `Mesh`, which is the only case that skips.
        match py.import("Mesh") {
            Ok(mesh) => {
                let shared = py.import("_mesh_shared").map_err(|error| {
                    format!("Mesh is built in but `_mesh_shared` did not import: {error}")
                })?;
                shared
                    .getattr("install")
                    .and_then(|install| install.call1((&mesh,)))
                    .map_err(|e| e.to_string())?;
                sys.getattr("modules")
                    .and_then(|modules| {
                        modules.call_method1("__setitem__", ("Mesh._shared", &shared))
                    })
                    .map_err(|e| e.to_string())?;
            }
            Err(error)
                if error.is_instance_of::<pyo3::exceptions::PyModuleNotFoundError>(py) => {}
            Err(error) => return Err(error.to_string()),
        }

        // Bring the scene layer (`pivy.coin`) up before any script imports it — the
        // analogue of `SoFCDB::init()` at GUI startup.
        ferrocad_inventor_py::install(py).map_err(|e| e.to_string())?;

        // The app is a GUI: tell the facade before the app script imports, so
        // import-time workbench code sees the same `GuiUp` upstream has.
        if gui() {
            py.import("FreeCAD")
                .map_err(|e| e.to_string())?
                .setattr("GuiUp", 1)
                .map_err(|e| e.to_string())?;
        }

        let module = py.import(entry_module()).map_err(|e| e.to_string())?;
        // The modern presentation layer (`ferrocad.stage`) attaches itself to the
        // `ferrocad` extension, so register it now that booting has imported it.
        ferrocad_stage_py::install(py).map_err(|e| e.to_string())?;
        module
            .getattr("bootstrap")
            .map_err(|e| e.to_string())?
            .call0()
            .map_err(|e| e.to_string())?
            .extract::<String>()
            .map_err(|e| e.to_string())
    })?;
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

/// Open a saved document and make it active (the `--open` path).
///
/// `FERROCAD_TIMING=1` prints how long it took: this is the parse and the shape
/// restore, and on a large `.FCStd` it is the first thing to check.
pub fn open_document(path: &Path) -> Result<OpenedDocument, String> {
    let timing = std::env::var_os("FERROCAD_TIMING").is_some();
    let started = std::time::Instant::now();
    let path = path.to_string_lossy();
    let opened = call_json("open_document", Some(path.as_ref()));
    if timing {
        eprintln!("ferrocad: open {:?} ({path})", started.elapsed());
    }
    opened
}

/// Save the active document under `path`; the suffix selects the serializer
/// (`.FCStd` upstream, `.ferrocad` native).
///
/// The host picked the path (the platform dialog). `saveAs` is FreeCAD's own verb,
/// and it records the file name, so a later save goes back to the same file.
pub fn save_document(path: &Path) -> Result<(), String> {
    let path = path.to_string_lossy();
    let _: serde_json::Value = call_json("save_document", Some(path.as_ref()))?;
    Ok(())
}

/// Close a document by name (used to drop the bootstrap sample).
pub fn close_document(name: &str) -> Result<(), String> {
    let _: serde_json::Value = call_json("close_document", Some(name))?;
    Ok(())
}

/// Make one open document active (`FreeCAD.setActiveDocument`).
///
/// Activation fires the Gui app's document listeners — `deactivated` on the outgoing
/// document and `activated` on the incoming one — which is what makes a provider
/// detach and attach its per-document effects. The facade and `ferrocad_core` share
/// one registry, so the engine's active marker moves with it.
pub fn activate_document(name: &str) -> Result<(), String> {
    let reply: serde_json::Value = call_json("activate_document", Some(name))?;
    if reply.get("ok").and_then(|ok| ok.as_bool()) == Some(false) {
        return Err(match reply.get("error").and_then(|error| error.as_str()) {
            Some(error) if !error.is_empty() => error.to_string(),
            _ => format!("no document {name}"),
        });
    }
    Ok(())
}

/// Apply the configured startup document, if one was set.
///
/// `boot` describes the sample document `bootstrap` created. When `--open` named
/// a file, this opens it, makes it active and closes the sample (unless the file
/// itself has that name). The shell then reads `model_tree` and `stage_meshes`
/// from the requested document, so the window and the headless render agree.
pub fn open_startup_document(boot: &mut Bootstrap) -> Result<Option<OpenedDocument>, String> {
    let Some(path) = startup_document() else {
        return Ok(None);
    };
    let opened = open_document(&path)?;
    if opened.document != boot.document {
        // A failure to drop the sample does not hide the document the user asked
        // for; the tree simply carries one extra entry.
        let _ = close_document(&boot.document);
    }
    boot.document = opened.document.clone();
    Ok(Some(opened))
}

/// The samples the app script registered for the shell's Samples pill.
///
/// The app script owns the list (the base script registers none); the shell reads it
/// once at boot. A payload too old to answer is an empty list, which leaves the pill
/// empty rather than showing rows that cannot load.
pub fn samples() -> Result<Vec<SampleInfo>, String> {
    call_json("samples", None)
}

/// Build one registered sample in a new document and make it active.
///
/// The app script's `load_sample` creates a fresh document (never opens the bundled
/// asset), so the loaded sample has no file name and Save asks for a destination.
pub fn load_sample(id: &str) -> Result<OpenedDocument, String> {
    call_json("load_sample", Some(id))
}

/// The workbench directories to scan: explicit config, then `FERROCAD_MODS_PATH`,
/// then a `mods/` directory beside the discovered `python/` tree.
pub(crate) fn mods_dirs() -> Vec<PathBuf> {
    if let Some(paths) = MODS_PATHS.get() {
        if !paths.is_empty() {
            return paths.clone();
        }
    }
    if let Ok(value) = std::env::var("FERROCAD_MODS_PATH") {
        let paths: Vec<PathBuf> = std::env::split_paths(&value).collect();
        if !paths.is_empty() {
            return paths;
        }
    }
    if let Ok(python_dir) = find_python_dir() {
        if let Some(parent) = python_dir.parent() {
            let mods = parent.join("mods");
            if mods.is_dir() {
                return vec![mods];
            }
        }
    }
    Vec::new()
}

/// Load workbench scripts (`Init.py`/`InitGui.py`) from the configured
/// directories. A broken workbench comes back as an entry in `errors`, never as a
/// hard failure.
pub fn load_workbenches() -> Result<WorkbenchReport, String> {
    let dirs: Vec<String> = mods_dirs()
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let arg = serde_json::to_string(&dirs).map_err(|e| e.to_string())?;
    call_json("load_workbenches", Some(&arg))
}

/// The console "hello world" line.
pub fn hello() -> Result<String, String> {
    Python::with_gil(|py| {
        let module = py.import(entry_module()).map_err(|e| e.to_string())?;
        module
            .getattr("hello")
            .map_err(|e| e.to_string())?
            .call0()
            .map_err(|e| e.to_string())?
            .extract::<String>()
            .map_err(|e| e.to_string())
    })
}

pub fn model_tree() -> Result<Vec<DocumentNode>, String> {
    call_json("model_tree", None)
}

/// The tessellated document shapes the viewport draws.
///
/// Empty for an empty document as well as for an edition with no display provider: the
/// two are told apart by [`display_surface`], which is what decides whether the
/// viewport's placeholder scene is drawn (and whether a headless run treats an empty
/// stage as an empty view or as a misconfiguration).
///
/// Reads `stage_meshes_typed` through PyO3 rather than the JSON string `stage_meshes`
/// returns: the JSON form turns every coordinate into text and parses it back, and that
/// cost grows with the triangle count. The row shape is identical, so `stage_meshes`
/// stays the entry point for scripts and the docs tooling, which want text.
///
/// The display hook still decides *what* is drawn: the rows come from
/// `FerroCAD.display_mesh`, dispatched in Python. Only the transport changed.
pub fn stage_meshes() -> Result<Vec<StageMesh>, String> {
    stage_meshes_skipping(&[])
}

/// The stage the display hook builds, skipping objects the host already meshed.
///
/// `have` names the objects the host built from their `Shape`. The app script skips
/// the default tessellator for those (a mod's own override still answers), so a
/// desktop sync does not copy the same triangles out to Python and back — measured
/// at 1.3 s against 35 ms for the same rows built in Rust on a 1.24 M-triangle
/// document.
pub fn stage_meshes_skipping(have: &[&str]) -> Result<Vec<StageMesh>, String> {
    let have = serde_json::to_string(have).map_err(|error| error.to_string())?;
    Python::with_gil(|py| -> Result<Vec<StageMesh>, String> {
        let module = py.import(entry_module()).map_err(|e| e.to_string())?;
        let rows = module
            .getattr("stage_meshes_typed")
            .map_err(|e| e.to_string())?
            .call1((have,))
            .map_err(|e| e.to_string())?;
        let mut meshes = Vec::new();
        for row in rows.try_iter().map_err(|e| e.to_string())? {
            let row = row.map_err(|e| e.to_string())?;
            let row = row.downcast::<PyDict>().map_err(|e| e.to_string())?;
            meshes.push(stage_mesh_from_row(row)?);
        }
        Ok(meshes)
    })
}

/// One `stage_meshes` row as the backend's [`StageMesh`].
///
/// A missing or `None` field takes the same default `#[serde(default)]` gives the JSON
/// form, so the two paths cannot disagree about an absent array.
fn stage_mesh_from_row(row: &Bound<'_, PyDict>) -> Result<StageMesh, String> {
    Ok(StageMesh {
        entity: required(row, "entity")?,
        object: required(row, "object")?,
        label: optional::<String>(row, "label")?.unwrap_or_default(),
        mesh: std::sync::Arc::new(Tessellation {
            positions: points(row, "positions")?,
            normals: points(row, "normals")?,
            triangles: indices(row, "triangles")?,
            triangle_parts: indices(row, "triangle_parts")?,
            edges: indices(row, "edges")?,
            segment_parts: indices(row, "segment_parts")?,
            vertices: indices(row, "vertices")?,
            vertex_parts: indices(row, "vertex_parts")?,
            parts: optional(row, "parts")?.unwrap_or_default(),
        }),
        origin: fixed::<3>(row, "origin")?,
        // The display hook answers with world-space positions; only a host that keeps the
        // tessellation frame reports a transform.
        placement: None,
        color: fixed::<4>(row, "color")?,
        display: optional::<String>(row, "display")?,
    })
}

/// A field every row must carry.
fn required<'py, T: FromPyObject<'py>>(row: &Bound<'py, PyDict>, key: &str) -> Result<T, String> {
    match row.get_item(key).map_err(|e| e.to_string())? {
        Some(value) => value
            .extract::<T>()
            .map_err(|e| format!("stage_meshes: {key}: {e}")),
        None => Err(format!("stage_meshes: row has no {key}")),
    }
}

/// A field a row may omit, or set to `None`.
fn optional<'py, T: FromPyObject<'py>>(
    row: &Bound<'py, PyDict>,
    key: &str,
) -> Result<Option<T>, String> {
    match row.get_item(key).map_err(|e| e.to_string())? {
        Some(value) if !value.is_none() => value
            .extract::<T>()
            .map(Some)
            .map_err(|e| format!("stage_meshes: {key}: {e}")),
        _ => Ok(None),
    }
}

/// An `[[f32; 3]]` field: a sequence of points, each a `(x, y, z)` tuple or list,
/// or `bytes` of packed little-endian `f32`s (three per point).
///
/// The Part hook emits tuples and a mod may emit lists, and PyO3's tuple extraction is
/// strict, so each point is read as a sequence of floats. A hook whose kernel already
/// holds the arrays can hand them over packed (`Shape.mesh(binary=True)`) and skip
/// building a Python object per point.
fn points(row: &Bound<'_, PyDict>, key: &str) -> Result<Vec<[f32; 3]>, String> {
    let Some(value) = row.get_item(key).map_err(|e| e.to_string())? else {
        return Ok(Vec::new());
    };
    if value.is_none() {
        return Ok(Vec::new());
    }
    if let Ok(packed) = value.downcast::<PyBytes>() {
        let bytes = packed.as_bytes();
        if bytes.len() % 12 != 0 {
            return Err(format!(
                "stage_meshes: {key}: packed points need 12 bytes each, got {}",
                bytes.len()
            ));
        }
        return Ok(bytes
            .chunks_exact(12)
            .map(|point| {
                [
                    f32::from_le_bytes([point[0], point[1], point[2], point[3]]),
                    f32::from_le_bytes([point[4], point[5], point[6], point[7]]),
                    f32::from_le_bytes([point[8], point[9], point[10], point[11]]),
                ]
            })
            .collect());
    }
    let mut points = Vec::new();
    for point in value.try_iter().map_err(|e| e.to_string())? {
        let point = point.map_err(|e| e.to_string())?;
        let xyz: Vec<f32> = point
            .extract()
            .map_err(|e| format!("stage_meshes: {key}: {e}"))?;
        let [x, y, z]: [f32; 3] = xyz.as_slice().try_into().map_err(|_| {
            format!(
                "stage_meshes: {key}: a point needs 3 numbers, got {}",
                xyz.len()
            )
        })?;
        points.push([x, y, z]);
    }
    Ok(points)
}

/// A `[u32]` field: a sequence of ints, or `bytes` of packed little-endian `u32`s.
fn indices(row: &Bound<'_, PyDict>, key: &str) -> Result<Vec<u32>, String> {
    let Some(value) = row.get_item(key).map_err(|e| e.to_string())? else {
        return Ok(Vec::new());
    };
    if value.is_none() {
        return Ok(Vec::new());
    }
    if let Ok(packed) = value.downcast::<PyBytes>() {
        let bytes = packed.as_bytes();
        if bytes.len() % 4 != 0 {
            return Err(format!(
                "stage_meshes: {key}: packed indices need 4 bytes each, got {}",
                bytes.len()
            ));
        }
        return Ok(bytes
            .chunks_exact(4)
            .map(|value| u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
            .collect());
    }
    value
        .extract()
        .map_err(|e| format!("stage_meshes: {key}: {e}"))
}

/// A fixed-length float field (`origin` is 3, `color` is 4).
///
/// A list or a tuple — the display hook builds `color` with `list(...)` and `origin`
/// with a tuple, so neither form can be assumed.
fn fixed<const N: usize>(row: &Bound<'_, PyDict>, key: &str) -> Result<Option<[f32; N]>, String> {
    let Some(value) = row.get_item(key).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if value.is_none() {
        return Ok(None);
    }
    let values: Vec<f32> = value
        .extract()
        .map_err(|e| format!("stage_meshes: {key}: {e}"))?;
    let array: [f32; N] = values.as_slice().try_into().map_err(|_| {
        format!(
            "stage_meshes: {key}: needs {N} numbers, got {}",
            values.len()
        )
    })?;
    Ok(Some(array))
}

/// The active document's name after a script ran, if there is one.
///
/// `bootstrap` reports the document it created, but a `--script` file may create
/// or switch documents; the meshes (`stage_meshes`) come from the *active* one, so
/// a report should name that one too.
pub fn active_document() -> Option<String> {
    #[derive(Deserialize)]
    struct ActiveDocument {
        document: String,
    }
    let report: ActiveDocument = call_json("active_document", None).ok()?;
    (!report.document.is_empty()).then_some(report.document)
}

/// Execute a Python file in the embedded interpreter (the `--script` path).
///
/// The file runs with `__name__ == "__main__"`, after the edition's `bootstrap`
/// has created the sample document. It may create objects, replace the active
/// document or save files; the subsequent `stage_meshes` call sees its result.
pub fn run_script(path: &std::path::Path) -> Result<(), String> {
    let path = path.to_string_lossy().into_owned();
    Python::with_gil(|py| {
        let runpy = py.import("runpy").map_err(|e| e.to_string())?;
        let kwargs = PyDict::new(py);
        kwargs
            .set_item("run_name", "__main__")
            .map_err(|e| e.to_string())?;
        runpy
            .call_method("run_path", (path,), Some(&kwargs))
            .map_err(|e| e.to_string())?;
        Ok(())
    })
}

/// The declarative handles the mods declare for a selection.
///
/// The values are kept raw so one malformed spec cannot make its siblings vanish;
/// the caller converts each with [`crate::manipulators::handle_from_value`] and
/// reports the ones that fail. The payload carries the selected object's name and
/// its first sub-element (the shell's selection vocabulary).
pub fn manipulator_specs(
    object: &str,
    element: Option<&str>,
) -> Result<Vec<serde_json::Value>, String> {
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(default)]
        specs: Vec<serde_json::Value>,
    }

    let payload = serde_json::json!({ "object": object, "element": element }).to_string();
    let envelope: Envelope = call_json("manipulator_specs", Some(&payload))?;
    Ok(envelope.specs)
}

/// Apply a manipulator commit to the document through the app script's `interaction`
/// hook.
///
/// The shell does not know what the manipulator means: the script routes the commit to
/// the workbench that registered an interaction provider (for Part, a
/// `Part::Fillet`/`Part::Chamfer`). `values` are the manipulator's numbers in its
/// documented order.
/// The script's answer for one interaction commit, or `None` when no provider owns it.
///
/// The edit a manipulator implies belongs to the module that registered a provider for
/// it (`FerroCAD.register_interaction_provider`); the app script answers `null` when no
/// provider claims the pair. That is what lets the document half run its own
/// implementation — the generic transform gizmo in a build with no edition mod.
pub fn interaction(
    commit: &ferrocad_stage::InteractionCommit,
    object: &str,
) -> Result<Option<ApplyResult>, String> {
    let values = serde_json::to_string(&commit.values).map_err(|e| e.to_string())?;
    let element = commit.element.clone().unwrap_or_default();
    // A creating commit may name the body it anchored on; the script receives the name
    // and the element, never the stage's entity id. An empty string is "no host".
    let host = match commit.host.as_ref() {
        Some(host) => serde_json::json!({
            "object": host.object.clone().unwrap_or_default(),
            "element": host.element.clone().unwrap_or_default(),
        })
        .to_string(),
        None => String::new(),
    };
    let raw = Python::with_gil(|py| -> Result<String, String> {
        let module = py.import(entry_module()).map_err(|e| e.to_string())?;
        module
            .getattr("interaction")
            .map_err(|e| e.to_string())?
            .call1((
                object,
                commit.manipulator.as_str(),
                commit.action.as_str(),
                element,
                values,
                host,
            ))
            .map_err(|e| e.to_string())?
            .extract::<String>()
            .map_err(|e| e.to_string())
    })?;
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

/// [`interaction`], with "no provider" reported as a refusal.
///
/// For a caller that has no document arm to fall back to — an edition's own test of
/// its interaction hook — an unclaimed commit is a final answer rather than "not
/// mine".
pub fn apply_interaction(
    commit: &ferrocad_stage::InteractionCommit,
    object: &str,
) -> Result<ApplyResult, String> {
    match interaction(commit, object)? {
        Some(result) => Ok(result),
        None => Ok(ApplyResult {
            ok: false,
            error: format!("no module handles {} {}", commit.manipulator, commit.action),
            failure: None,
        }),
    }
}

/// Replace the facade's selection snapshot (`FreeCADGui.Selection`).
///
/// The shell owns the selection; the facade mirrors it so a command's `IsActive`
/// and `Activated` see what the UI shows. Called after every selection change.
pub fn set_selection(items: &[SelectionItem]) -> Result<(), String> {
    let payload = serde_json::to_string(items).map_err(|e| e.to_string())?;
    let _: serde_json::Value = call_json("set_selection", Some(&payload))?;
    Ok(())
}

/// Drain the selection writes a script queued (`FreeCADGui.Selection.addSelection` …).
///
/// The facade cannot command the viewport synchronously, so `addSelection`,
/// `removeSelection`, `clearSelection` and `setPreselection` update its snapshot and
/// queue the operation. The shell applies the queue to its own selection, which is
/// what makes a scripted selection visible to the viewport (and arms the workbench's
/// manipulators for it). Draining empties the queue.
pub fn take_selection_requests() -> Result<Vec<SelectionRequest>, String> {
    call_json("take_selection_requests", None)
}

/// Mirror the shell's presentation state to `FerroCADGui.ViewState`.
///
/// A checkable command (`App_ToggleGrid`) reads this in `IsChecked`, so the push
/// happens before the command list is refreshed.
pub fn set_view_state(state: &ViewState) -> Result<(), String> {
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
    let _: serde_json::Value = call_json("set_view_state", Some(&payload))?;
    Ok(())
}

/// The registered workbench commands, with their live state.
pub fn commands() -> Result<Vec<CommandInfo>, String> {
    call_json("commands", None)
}

/// The grid's active provider and spacing (T4).
///
/// Read once when the grid popover opens, not per frame: it crosses into the
/// interpreter and the provider only changes on a settings edit.
pub fn grid_summary() -> Result<GridSummary, String> {
    call_json("grid_summary", None)
}

/// The axis cross's active provider and geometry.
///
/// Read once when the axis popover opens, not per frame: it crosses into the
/// interpreter and the provider only changes on a settings edit.
pub fn axis_summary() -> Result<AxisSummary, String> {
    call_json("axis_summary", None)
}

/// Every registered provider feature for the Dev Tools providers panel.
pub fn provider_features() -> Result<Vec<ProviderFeature>, String> {
    call_json("provider_features", None)
}

/// The persisted viewport GPU adapter setting.
///
/// The Python helper returns the stored string itself (not JSON), so this
/// extracts it directly instead of going through [`call_json`]. The shell reads
/// it when it creates the viewport and when the Dev Tools panel opens.
pub fn gpu_adapter() -> Result<String, String> {
    Python::with_gil(|py| {
        let module = py.import(entry_module()).map_err(|e| e.to_string())?;
        module
            .getattr("gpu_adapter")
            .map_err(|e| e.to_string())?
            .call0()
            .map_err(|e| e.to_string())?
            .extract::<String>()
            .map_err(|e| e.to_string())
    })
}

/// Persist the viewport GPU adapter setting and report the outcome.
///
/// The payload is `{"value": "..."}`; a rejected value comes back as an
/// outcome with `ok: false`, never as a bridge error, so the shell can show it.
pub fn set_gpu_adapter(value: &str) -> Result<GpuPreferenceOutcome, String> {
    let payload = serde_json::json!({ "value": value }).to_string();
    call_json("set_gpu_adapter", Some(&payload))
}

/// Run a workbench command by id.
pub fn run_command(name: &str) -> Result<CommandOutcome, String> {
    call_json("run_command", Some(name))
}

/// Switch the active provider for `feature` to `backend`.
///
/// The payload is `{"feature": ..., "backend": ...}`; the answer is the same
/// `CommandOutcome` shape as `run_command`, carrying the merged `view` request and
/// a status line.
pub fn set_provider(feature: &str, backend: &str) -> Result<CommandOutcome, String> {
    let payload = serde_json::json!({"feature": feature, "backend": backend}).to_string();
    call_json("set_provider", Some(&payload))
}

/// Re-read a feature's active provider, returning the `view` request it claims.
///
/// A provider's `activate` runs on a document activation inside Python, and the
/// shell never sees the request it returns. This is the shell's way to ask the
/// same backend again once a viewport exists, without switching providers.
pub fn refresh_providers(feature: &str) -> Result<CommandOutcome, String> {
    call_json("refresh_providers", Some(feature))
}

/// The WGSL source the active provider of `feature` supplies, or `None`.
pub fn provider_skin(feature: &str) -> Result<Option<String>, String> {
    let payload = serde_json::json!({ "feature": feature }).to_string();
    let skin: ProviderSkin = call_json("provider_skin", Some(&payload))?;
    Ok(skin.source)
}

/// Accept an open dialog: one JSON payload (the token and the typed values).
pub fn dialog_accept(token: &str, values: &serde_json::Value) -> Result<CommandOutcome, String> {
    let payload = serde_json::json!({ "token": token, "values": values }).to_string();
    call_json("dialog_accept", Some(&payload))
}

/// Cancel an open dialog; the facade drops its token.
pub fn dialog_cancel(token: &str) -> Result<CommandOutcome, String> {
    call_json("dialog_cancel", Some(token))
}

pub fn properties(object: &str) -> Result<Vec<PropRow>, String> {
    call_json("properties", Some(object))
}

/// The appearance the edition's preset (and the user's stored values) resolve to.
///
/// Returns a command-outcome shape so the boot path can apply `view` through the same
/// [`ViewState::apply`](ferrocad_shell_core::view::ViewState::apply) it uses for a command. Called
/// once, before the first window: stored appearance is a *value*, not a request, so
/// nothing would draw it otherwise.
pub fn appearance_view() -> Result<CommandOutcome, String> {
    call_json("appearance_view", None)
}

pub fn evaluate(code: &str) -> Result<EvalResult, String> {
    call_json("evaluate", Some(code))
}

/// The object's placement rotation as a quaternion `[w, x, y, z]`.
///
/// The stage items are world-space tessellations with an identity placement, so the
/// document's own orientation is not on the stage. The rotation fields' ABS mode needs
/// it, and this is the smallest bridge: one console expression, parsed back as the list
/// the helper prints. FreeCAD's `Rotation.Q` is `(x, y, z, w)`, so it is reordered into
/// this crate's `[w, x, y, z]`. `None` when the object (or its `Placement`) is absent.
pub fn rotation_quaternion(object: &str) -> Option<[f64; 4]> {
    let name = serde_json::to_string(object).ok()?;
    let code = format!(
        "list(__import__('FreeCAD').ActiveDocument.getObject({name}).Placement.Rotation.Q)"
    );
    let result = evaluate(&code).ok()?;
    if !result.ok {
        return None;
    }
    let q: [f64; 4] = serde_json::from_str(result.output.trim()).ok()?;
    Some([q[3], q[0], q[1], q[2]])
}

/// Set one property from its editor string. The Python side wraps the change in
/// a named transaction and recomputes.
pub fn set_property(object: &str, property: &str, value: &str) -> Result<SetResult, String> {
    let raw = Python::with_gil(|py| -> Result<String, String> {
        let module = py.import(entry_module()).map_err(|e| e.to_string())?;
        module
            .getattr("set_property")
            .map_err(|e| e.to_string())?
            .call1((object, property, value))
            .map_err(|e| e.to_string())?
            .extract::<String>()
            .map_err(|e| e.to_string())
    })?;
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

/// Toggle or set one object's visibility, in one named transaction.
///
/// FreeCAD keeps `Visibility` on the view object; the document property this adds is
/// what makes the change part of the undo history and what the Part display hook
/// reads. A toggle reads the view state first because a freshly added
/// `App::PropertyBool` defaults to false and would otherwise hide on the first
/// "show" as well.
///
/// `visible` is `None` to toggle. The returned outcome carries the state that now
/// applies, so the shell's status line can say `show X` or `hide X` without a second
/// read.
pub fn set_visibility(object: &str, visible: Option<bool>) -> Result<VisibilityOutcome, String> {
    // The implementation is `ferrocad_shell.set_visibility`, so the eye icon and the
    // `App_ToggleVisibility` command share one transaction shape and one property rule.
    let payload = serde_json::json!({ "object": object, "visible": visible }).to_string();
    call_json("set_visibility", Some(&payload))
}

/// The answer [`add_datum_plane`] reads back: the created object's name, or why not.
#[derive(Debug, Clone, Deserialize)]
struct DatumPlaneOutcome {
    ok: bool,
    #[serde(default)]
    object: String,
    #[serde(default)]
    error: String,
}

/// Ask the entry module to create a selectable datum plane at `origin`/`u`/`v`.
///
/// The frame is the viewport's active workplane, which the shell owns; the document
/// object is the edition's. The payload carries the three vectors in millimetres and
/// the answer names the object it created, or why it could not.
pub fn add_datum_plane(origin: Vector3, u: Vector3, v: Vector3) -> Result<String, String> {
    let payload = serde_json::json!({
        "origin": [origin.x, origin.y, origin.z],
        "u": [u.x, u.y, u.z],
        "v": [v.x, v.y, v.z],
    })
    .to_string();
    let outcome: DatumPlaneOutcome = call_json("add_datum_plane", Some(&payload))?;
    if !outcome.ok {
        return Err(if outcome.error.is_empty() {
            "the edition did not create the plane".to_string()
        } else {
            outcome.error
        });
    }
    Ok(outcome.object)
}

/// The `pivy.coin` script that builds the demo cube, the way a workbench would.
///
/// It is the Python twin of [`ferrocad_viewport::scene::sample_scene`], so the
/// viewport shows the same object however the scene is built. The host runs it and
/// extracts the
/// tree it leaves in `root`.
const INVENTOR_SCENE_SCRIPT: &str = r#"
from pivy import coin

root = coin.SoSeparator()

material = coin.SoMaterial()
material.diffuseColor.setValue((0.9, 0.6, 0.2, 1.0))
root.addChild(material)

transform = coin.SoTransform()
transform.rotation = (1.0, 1.0, 0.0, 0.6)
root.addChild(transform)

coords = coin.SoCoordinate3()
coords.point.setValues(0, [
    (-1.0, -1.0, -1.0), (1.0, -1.0, -1.0), (1.0, 1.0, -1.0), (-1.0, 1.0, -1.0),
    (-1.0, -1.0, 1.0), (1.0, -1.0, 1.0), (1.0, 1.0, 1.0), (-1.0, 1.0, 1.0),
])
root.addChild(coords)

faces = coin.SoIndexedFaceSet()
faces.coordIndex.setValues(0, [
    4, 5, 6, 4, 6, 7,
    1, 0, 3, 1, 3, 2,
    0, 4, 7, 0, 7, 3,
    5, 1, 2, 5, 2, 6,
    7, 6, 2, 7, 2, 3,
    0, 1, 5, 0, 5, 4,
])
root.addChild(faces)

# A workbench-style callback: report the pick when a mouse button is released.
def _report(event_cb):
    event = event_cb.getEvent()
    picked = event_cb.getPickedPoint()
    if picked is not None:
        print("ferrocad: SoEventCallback picked", picked.getPoint(),
              "face", picked.getDetail().getFaceIndex())

_events = coin.SoEventCallback()
_events.addEventCallback(coin.SoMouseButtonEvent.getClassTypeId(), _report)
root.addChild(_events)
"#;

/// Build the viewport scene the workbench way: run a
/// `from pivy import coin` script and extract the tree it builds.
///
/// The scene layer is registered into the embedded interpreter on demand (so the
/// demo works without a full [`bootstrap`]), and the tree is copied into a
/// [`Scene`] the renderer compiles — the same path the Rust sample uses.
///
/// This is the **placeholder** scene, drawn only when the edition cannot draw the
/// document: an empty document in an edition with a display provider must stay empty,
/// or the pane shows an object the tree cannot select (see [`display_surface`]). The
/// RustPython host answers the same way for the browser.
pub fn inventor_scene() -> Result<Scene, String> {
    if display_surface() {
        return Ok(Scene::default());
    }
    Python::with_gil(|py| -> Result<Scene, String> {
        ferrocad_inventor_py::install(py).map_err(|e| e.to_string())?;
        let globals = PyDict::new(py);
        let code = std::ffi::CString::new(INVENTOR_SCENE_SCRIPT).map_err(|e| e.to_string())?;
        py.run(&code, Some(&globals), None)
            .map_err(|e| e.to_string())?;
        let root = globals
            .get_item("root")
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "the scene script did not leave a `root` node".to_string())?;
        ferrocad_inventor_py::extract_scene(&root).map_err(|e| e.to_string())
    })
}

/// Whether this edition registers a display provider — a workbench that draws the
/// document itself.
///
/// The host's fallback scene is for a build **without** one: the base app has no kernel,
/// so its pane would be blank, and the demo cube is what exercises the render and pick
/// path there. An edition that registered a provider owns the pane, where an empty
/// document has to read as an empty view. A payload too old to answer is treated as
/// "no provider", which is the base script's own case.
///
/// The headless run uses the same answer: an empty stage is a legitimate empty view for
/// an edition that draws the document, but it means "nothing is configured to draw"
/// for one that does not.
pub(crate) fn display_surface() -> bool {
    #[derive(serde::Deserialize)]
    struct Surface {
        #[serde(default)]
        providers: usize,
    }
    call_json::<Surface>("display_surface", None)
        .map(|surface| surface.providers > 0)
        .unwrap_or(false)
}

/// Dispatch an input event (with its pick) to the active Python `SoEventCallback`s.
///
/// Returns whether any callback ran. The active callback ids travel in the neutral
/// [`Directives`] beside the draw queue (see `docs/developer/viewport/directives.md`); the callables live
/// on the facade side, so the tree does not need to be re-extracted to reach them.
pub fn dispatch(directives: &Directives, event: &Event, hit: Option<&Hit>) -> bool {
    // A document with no `SoEventCallback` has nothing to hear the event. Every pointer
    // move comes through here, so the empty case must not cross into the interpreter at
    // all — acquiring the GIL and flushing its streams per move showed up on the hover
    // path long before any script ran.
    if directives.event_callbacks().next().is_none() {
        return false;
    }
    Python::with_gil(|py| {
        let invoked = ferrocad_inventor_py::dispatch_event(py, directives, event, hit)
            .unwrap_or_else(|e| {
                eprintln!("ferrocad: event dispatch failed: {e}");
                false
            });
        // A callback's `print` is block-buffered and the embedded interpreter is not
        // finalized, so flush the streams rather than lose the output. Nothing can have
        // printed when no callback ran.
        if invoked {
            flush_output(py);
        }
        invoked
    })
}

/// Flush Python's standard streams, so `print` from a script reaches the terminal.
pub fn flush_output(py: Python<'_>) {
    if let Ok(sys) = py.import("sys") {
        for name in ["stdout", "stderr"] {
            if let Ok(stream) = sys.getattr(name) {
                let _ = stream.call_method0("flush");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_inventor::compile;

    /// The host builds its viewport scene from a `pivy.coin` script; check
    /// that it extracts and compiles to the expected cube without a GPU.
    ///
    /// The base script registers no display provider, so the demo cube *is* the pane
    /// there — that is the case this placeholder exists for.
    #[test]
    fn inventor_scene_script_builds_a_compilable_cube() {
        let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Python::with_gil(add_python_dir);
        assert!(
            !display_surface(),
            "the geometry-free base script registers no display provider"
        );
        let scene = inventor_scene().expect("build the scene from Python");
        let (queue, _) = compile(&scene);
        assert_eq!(queue.len(), 1, "one mesh in the cube");
        assert_eq!(queue.packets[0].state.color, [0.9, 0.6, 0.2, 1.0]);
    }

    /// An edition whose workbench draws the document owns the pane: an empty document
    /// gets an empty scene, not the demo cube (which nothing could select in the tree).
    #[test]
    fn a_display_provider_empties_the_placeholder_scene() {
        let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // A callable that answers `None` for every object: it claims nothing, but its
        // presence is exactly what makes an edition the owner of the viewport.
        let provider = Python::with_gil(|py| {
            let code = std::ffi::CString::new("lambda obj: None").unwrap();
            let function = py.eval(&code, None, None).expect("evaluate the probe");
            display_registry(py).append(&function).expect("register the probe");
            function.unbind()
        });
        assert!(display_surface(), "one provider is a display surface");
        let scene = inventor_scene();
        Python::with_gil(|py| {
            display_registry(py)
                .call_method1("remove", (provider,))
                .expect("unregister the probe");
        });
        let scene = scene.expect("an empty scene, not an error");
        assert!(
            scene.root.children.is_empty(),
            "an empty document in a document-drawing edition stays empty"
        );
    }

    /// `FerroCAD._DISPLAY_PROVIDERS`, the paid-in list the probe above edits.
    fn display_registry<'py>(py: Python<'py>) -> Bound<'py, pyo3::types::PyList> {
        add_python_dir(py);
        py.import("FerroCAD")
            .expect("import FerroCAD")
            .getattr("_DISPLAY_PROVIDERS")
            .expect("the display registry")
            .downcast_into()
            .expect("a list")
    }

    /// Put the facade directory on `sys.path`, as a completed boot leaves it.
    ///
    /// A test that runs before [`bootstrap`](super::bootstrap) has an interpreter with
    /// no `python/` on the path, so the app script — and the `FerroCAD` module
    /// [`display_surface`] asks — would not import.
    fn add_python_dir(py: Python<'_>) {
        let dir = find_python_dir()
            .expect("locate python/")
            .to_string_lossy()
            .into_owned();
        let path: Bound<'_, pyo3::types::PyList> = py
            .import("sys")
            .unwrap()
            .getattr("path")
            .unwrap()
            .downcast_into()
            .unwrap();
        let present = path
            .iter()
            .any(|entry| entry.extract::<String>().is_ok_and(|value| value == dir));
        if !present {
            path.call_method1("insert", (0, dir)).unwrap();
        }
    }

    /// The script registers an `SoEventCallback`; dispatching a mouse-button event
    /// must reach it.
    #[test]
    fn dispatch_reaches_the_scripted_event_callback() {
        let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let scene = inventor_scene().expect("build the scene from Python");
        let (_, directives) = compile(&scene);
        let hit = Hit {
            id: ferrocad_inventor::PickId(0),
            point: [0.0, 0.0, 1.0],
            normal: [0.0, 0.0, 1.0],
            part: 0,
            element: Some(1),
            topology: ferrocad_inventor::Topology::Triangles,
            distance: 1.0,
        };
        let event = Event::MouseButton {
            position: [10, 10],
            button: 1,
            down: true,
        };
        assert!(
            dispatch(&directives, &event, Some(&hit)),
            "the scripted SoEventCallback should have run"
        );
    }

    /// The host registers the modern-stack facade after `ferrocad` is imported, so a
    /// script can reach it as `ferrocad.stage`.
    #[test]
    fn the_stage_facade_attaches_to_ferrocad() {
        let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Python::with_gil(|py| {
            // What the host does: put the facade directory on `sys.path`.
            let dir = find_python_dir().expect("locate python/");
            let sys = py.import("sys").unwrap();
            sys.getattr("path")
                .unwrap()
                .call_method1("insert", (0, dir.to_string_lossy().to_string()))
                .unwrap();

            let ferrocad = py
                .import("ferrocad")
                .expect("import the ferrocad extension");
            ferrocad_stage_py::install(py).expect("install ferrocad.stage");
            let stage = ferrocad.getattr("stage").expect("ferrocad.stage");
            assert!(stage.getattr("ShapeItem").is_ok(), "stage.ShapeItem");
        });
    }
}
