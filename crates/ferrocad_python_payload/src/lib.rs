//! The Python pack the wasm shell embeds, copied from the workspace's `python/` tree.
//!
//! `include_str!` cannot reach outside a crate's package root, and a published
//! subcrate's tarball carries only its own directory. The files therefore live
//! under [`payload/`](payload) here, one copy shared by every crate that embeds
//! them, and `tools/python_payload.py --check` fails when they drift from the
//! canonical sources.
//!
//! Besides the shared facade, the pack carries the app scripts an embedded runtime
//! can boot: `ferrocad_shell` (the base), `ferrocad_parametric` and
//! `ferrocad_simplecad` (the browser's editions), and the `Sketcher` module the
//! parametric script imports.

/// The one startup document both hosts boot (`python/ferrocad_shell/Sample.FCStd`).
pub const SAMPLE_FCSTD: &[u8] = include_bytes!("../payload/ferrocad_shell/Sample.FCStd");

/// `python/ferrocad_shell`, the **same source** the native assembly runs.
pub const SHELL: &str = include_str!("../payload/ferrocad_shell/__init__.py");

/// The generated built-in catalogue the module reads beside itself at import.
pub const CATALOG: &str = include_str!("../payload/ferrocad_shell/catalog.json");

/// The **shared** `Part` classes over the geometry doorway (`python/_part_shared.py`).
///
/// Installed as `Part._shared` by both interpreters, so a script reaches the one class
/// set instead of the native `Part.Shape` the binding ships.
pub const PART_SHARED: &str = include_str!("../payload/_part_shared.py");

/// The **shared** `Mesh` / `MeshPart` classes over the mesh doorway (`python/_mesh_shared.py`).
///
/// Installed as `Mesh._shared` by both interpreters; `MeshPart.meshFromShape` tessellates
/// a Python shape and welds it through the doorway, so the module names neither `Part`
/// nor the kernel.
pub const MESH_SHARED: &str = include_str!("../payload/_mesh_shared.py");

/// The **shared** `FreeCAD` package: documents, parameters, units and Base values.
pub const FREECAD_INIT: &str = include_str!("../payload/FreeCAD/__init__.py");
pub const FREECAD_BASE: &str = include_str!("../payload/FreeCAD/Base.py");
pub const FREECAD_UNITS: &str = include_str!("../payload/FreeCAD/Units.py");
pub const FREECAD_CONSOLE: &str = include_str!("../payload/FreeCAD/Console.py");
pub const FREECAD_VIEW_STYLE: &str = include_str!("../payload/FreeCAD/_view_style.py");

/// The **shared** `FerroCADGui`: the same source the desktop's CPython half loads.
pub const FERROCADGUI: &str = include_str!("../payload/FerroCADGui/__init__.py");

/// The **shared** `FreeCADGui`: commands, selection, dialogs and document observers.
pub const FREECADGUI: &str = include_str!("../payload/FreeCADGui/__init__.py");

/// The **shared** Draft control surface (`from . import draft`).
pub const FREECADGUI_DRAFT: &str = include_str!("../payload/FreeCADGui/draft.py");

/// The **shared** `FerroCAD` package: the semantic stores the desktop runs.
pub const FERROCAD_INIT: &str = include_str!("../payload/FerroCAD/__init__.py");
pub const FERROCAD_PARAMS: &str = include_str!("../payload/FerroCAD/_params.py");
pub const FERROCAD_GRID: &str = include_str!("../payload/FerroCAD/_grid.py");
pub const FERROCAD_AXIS: &str = include_str!("../payload/FerroCAD/_axis.py");
pub const FERROCAD_GIZMO: &str = include_str!("../payload/FerroCAD/_gizmo.py");

/// The `Sketcher` module's constraint records (`python/Sketcher`).
///
/// `ferrocad_parametric` imports it at module scope; without it the edition cannot
/// boot in an embedded runtime.
pub const SKETCHER: &str = include_str!("../payload/Sketcher/__init__.py");

/// The Parametric edition's app script (`python/ferrocad_parametric`).
///
/// It re-exports `ferrocad_shell`'s data functions, registers the Part display and
/// interaction providers, and declares the creation commands the browser's create
/// dock needs.
pub const PARAMETRIC: &str = include_str!("../payload/ferrocad_parametric/__init__.py");

/// The SimpleCAD edition's app script (`python/ferrocad_simplecad`).
///
/// It re-exports the Parametric script and adds the `SimpleCAD_*` commands.
pub const SIMPLECAD: &str = include_str!("../payload/ferrocad_simplecad/__init__.py");

/// The Sculpt edition's app script (`python/ferrocad_sculpt`).
///
/// It re-exports the Parametric script and adds the `Sculpt_*` commands and the
/// sculpted startup sample; the `Sculpt` package below is its document model.
pub const SCULPT: &str = include_str!("../payload/ferrocad_sculpt/__init__.py");

/// The `Sculpt` package (`python/Sculpt`), one const per module.
///
/// `ferrocad_sculpt` imports all of them at module scope, so an embedded runtime
/// installs the whole package before the app script.
pub const SCULPT_INIT: &str = include_str!("../payload/Sculpt/__init__.py");
pub const SCULPT_COMMANDS: &str = include_str!("../payload/Sculpt/commands.py");
pub const SCULPT_DISPLAY: &str = include_str!("../payload/Sculpt/display.py");
pub const SCULPT_INTERACTION: &str = include_str!("../payload/Sculpt/interaction.py");
pub const SCULPT_OBJECTS: &str = include_str!("../payload/Sculpt/objects.py");
pub const SCULPT_PATCHES: &str = include_str!("../payload/Sculpt/patches.py");
pub const SCULPT_SUBDIVISION: &str = include_str!("../payload/Sculpt/subdivision.py");
