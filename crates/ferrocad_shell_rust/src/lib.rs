//! The Part-backed document half: a real document whose features are computed by the
//! OCCT kernel.
//!
//! [`ferrocad_shell_doc`] owns the backend — the document graph, the property rows,
//! the undo history, `.FCStd` I/O, the model tree, the viewport stage and the command
//! catalogue. This crate supplies its [`PartEngine`]: object-type registration, the
//! embedded `Part::Box` + `Part::Fillet` sample, tessellation, and the two Part
//! feature edits a manipulator commit asks for.
//!
//! ```text
//! ferrocad_shell_rust -> ferrocad_shell_doc, ferrocad_part, ferrocad_occt, ferrocad_geom
//!                        must NOT -> gpui, pyo3, wasm-bindgen
//! ```
//!
//! It is the backend both the browser host (`ferrocad_web_gpui`) and a desktop
//! edition install — that is why this crate names no window system and no
//! interpreter. A build that links no kernel uses
//! [`ferrocad_shell_doc::DocumentBackend`] directly and never depends on this crate;
//! that is what keeps the base app and the toy edition kernel-free.
//!
//! # Which kernel
//!
//! [`resolve_kernel`] picks the OCCT the document half registers. The default is the
//! **WIT component**: the same geometry behind the product-shaped
//! `ferrocad:geometry` boundary (`ferrocad_geom_wasm_host`). That boundary wires a
//! subset of the trait, so an op outside it keeps its `UnsupportedOperation`
//! default. It loads `ferrocad_geometry.component.wasm` from
//! `FERROCAD_GEOMETRY_COMPONENT`, `FERROCAD_KERNEL_DIR`, `target/`, or beside the
//! executable; when that is absent — or the build turned `wit-kernel` off — it falls
//! back to native OCCT. `--geometry-backend=native` forces the linked kernel.
//!
//! The raw `alloc`/`invoke` sandbox (Door 2) is retired as a runtime and survives
//! only in the conformance/bench harness. `--geometry-backend=wasm` is still parsed
//! for compatibility but selects the WIT component with a log line.
//!
//! # What is real, and what is not
//!
//! Real: `Document::recompute`, the Part object types, the kernel, tessellation into
//! `StageMesh`es, picking (the shell's CPU ray cast over that stage), property edits
//! through [`AppBackend::set_property`](ferrocad_shell_api::app::AppBackend::set_property)
//! followed by a recompute, the undo history and file I/O at the byte level.
//!
//! Not yet: expressions, binary file I/O, and anything scripted — there is no
//! interpreter in this crate, so `evaluate` says so rather than pretending. The two
//! file verbs are the **shell's**: a host installs a `FilePicker`, and the backend
//! only moves bytes (`open_document`/`save_document`).

use std::sync::{Arc, OnceLock};

use ferrocad_core::{Document, DocumentObject, ObjectId, Placement, Property, Quantity, Unit};
use ferrocad_geom::{GeometryBackend, Tessellation, TessellationOptions};
#[cfg(not(target_family = "wasm"))]
use ferrocad_occt::OcctBackend;
use ferrocad_part::{
    CHAMFER_TYPE, CUT_TYPE, EXTRUSION_TYPE, FILLET_TYPE, FUSE_TYPE, backend, shape_of,
};
use ferrocad_shell_api::GeometryKernel;
pub use ferrocad_shell_doc::DocumentBackend;
use ferrocad_shell_doc::{DocumentEngine, hide_object};

/// The process-wide kernel, built once from the selection [`resolve_kernel`] saw.
static KERNEL: OnceLock<Arc<dyn GeometryBackend>> = OnceLock::new();

/// Build (once) the geometry kernel this process registers.
///
/// [`GeometryKernel::Wit`] — the default — loads the geometry component
/// (`ferrocad_geometry.component.wasm`, see [`locate_component`]). Native OCCT is
/// the fallback when the component is absent or fails to load, so a selection can
/// never leave the document half without a kernel and the fallback is logged
/// rather than silent. The raw `alloc`/`invoke` sandbox (Door 2) is retired as a
/// runtime: it survives only in the conformance/bench harness.
///
/// `choice` is what `--geometry-backend=` asked for. `None` consults
/// `FERROCAD_GEOMETRY_BACKEND`, then defaults to the WIT component. A `wasm`
/// request is accepted for compatibility but selects the WIT component too.
///
/// Whether the WIT component can be found is a property of *this run*, not of the
/// target: a wasm build has the kernel linked and always answers from it.
/// Pre-seed the process-wide kernel before [`resolve_kernel`] builds one.
///
/// The browser host uses this to install its main-thread WIT bridge; it has no
/// command line, so the seeded kernel is the choice. [`install_kernel`] then
/// registers it with `ferrocad_part` like any other. Returns `false` when a
/// kernel is already installed.
pub fn install_backend(kernel: Arc<dyn GeometryBackend>) -> bool {
    KERNEL.set(kernel).is_ok()
}

pub fn resolve_kernel(choice: Option<GeometryKernel>) -> Arc<dyn GeometryBackend> {
    Arc::clone(KERNEL.get_or_init(|| build_kernel(choice)))
}

fn build_kernel(choice: Option<GeometryKernel>) -> Arc<dyn GeometryBackend> {
    let preference = choice
        .or_else(|| GeometryKernel::from_env().unwrap_or(None))
        .unwrap_or_default();
    // Door 2 (the raw `alloc`/`invoke` sandbox) is retired as a runtime; it
    // survives only in the conformance/bench harness. A request for it selects
    // the WIT component, which runs the same OCCT build behind the product
    // boundary, rather than failing.
    let preference = if matches!(preference, GeometryKernel::Wasm) {
        eprintln!(
            "ferrocad: geometry kernel: the raw wasm sandbox is retired; \
             using the WIT component"
        );
        GeometryKernel::Wit
    } else {
        preference
    };
    match preference {
        GeometryKernel::Wit => {
            #[cfg(all(feature = "wit-kernel", not(target_family = "wasm")))]
            match wit_kernel() {
                Ok(Some(kernel)) => {
                    eprintln!("ferrocad: geometry kernel: OCCT in the WIT component");
                    return kernel;
                }
                Ok(None) => eprintln!(
                    "ferrocad: geometry kernel: no geometry component; using native OCCT \
                     (set FERROCAD_GEOMETRY_COMPONENT or build \
                     target/ferrocad_geometry.component.wasm)"
                ),
                Err(error) => eprintln!(
                    "ferrocad: geometry kernel: the geometry component did not load: \
                     {error}; using native OCCT"
                ),
            }
            #[cfg(not(all(feature = "wit-kernel", not(target_family = "wasm"))))]
            eprintln!(
                "ferrocad: geometry kernel: {}",
                if cfg!(target_family = "wasm") {
                    "no linked kernel; using the null backend"
                } else {
                    "OCCT linked into the module"
                }
            );
        }
        GeometryKernel::Native => {
            eprintln!("ferrocad: geometry kernel: native OCCT (--geometry-backend=native)");
        }
        GeometryKernel::Wasm => unreachable!("remapped to the WIT component above"),
    }
    native_kernel()
}

/// The WIT component kernel, when an artifact was found and loaded.
#[cfg(all(feature = "wit-kernel", not(target_family = "wasm")))]
fn wit_kernel() -> Result<Option<Arc<dyn GeometryBackend>>, String> {
    use ferrocad_geom_wasm_host::WasmGeometryHost;

    let Some(path) = locate_component() else {
        return Ok(None);
    };
    let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let host = WasmGeometryHost::from_bytes(&bytes).map_err(|error| error.to_string())?;
    Ok(Some(Arc::new(host)))
}

/// The geometry component `tools/package-kernel.sh` writes beside the raw pair.
#[cfg(all(feature = "wit-kernel", not(target_family = "wasm")))]
const COMPONENT_NAME: &str = "ferrocad_geometry.component.wasm";

/// Where the WIT component is looked for, most specific first.
///
/// 1. `FERROCAD_GEOMETRY_COMPONENT` — the component file itself.
/// 2. `FERROCAD_KERNEL_DIR` — the directory an edition stages the kernel in.
/// 3. The checkout's `target/` (see `build-geometry.sh`), then the packaged
///    layouts from [`component_search_dirs`]: `target/kernel`, then the
///    executable-relative forms including `<exe>/lib/ferrocad/kernel`.
/// 4. The working directory.
///
/// The component rides beside the raw pair under `lib/ferrocad/kernel`. Unlike
/// the raw module it has no manifest, so only the filename has to match.
#[cfg(all(feature = "wit-kernel", not(target_family = "wasm")))]
fn locate_component() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;

    if let Ok(path) = std::env::var("FERROCAD_GEOMETRY_COMPONENT") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(dir) = std::env::var("FERROCAD_KERNEL_DIR") {
        let path = PathBuf::from(dir).join(COMPONENT_NAME);
        if path.is_file() {
            return Some(path);
        }
    }
    // A checkout: `build-geometry.sh` writes the component to the workspace
    // target directory, which the packaged-layout search does not name.
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(COMPONENT_NAME);
    if target.is_file() {
        return Some(target);
    }
    locate_component_in(&component_search_dirs()).or_else(|| {
        let cwd = PathBuf::from(COMPONENT_NAME);
        cwd.is_file().then_some(cwd)
    })
}

/// The directories a packaged component can live in, most specific first.
#[cfg(all(feature = "wit-kernel", not(target_family = "wasm")))]
fn component_search_dirs() -> Vec<std::path::PathBuf> {
    // The packaged layouts: `$FERROCAD_KERNEL_DIR`, the checkout's
    // `target/kernel`, then the executable-relative forms (an edition stages the
    // component under `lib/ferrocad/kernel`).
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("FERROCAD_KERNEL_DIR") {
        dirs.push(std::path::PathBuf::from(dir));
    }
    dirs.push(std::path::PathBuf::from("target/kernel"));
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        dirs.push(bin.join("kernel"));
        dirs.push(bin.join("lib").join("ferrocad").join("kernel"));
        if let Some(prefix) = bin.parent() {
            dirs.push(prefix.join("lib").join("ferrocad").join("kernel"));
        }
        dirs.push(bin.to_path_buf());
        let mut up = bin.parent();
        for _ in 0..2 {
            let Some(dir) = up else { break };
            dirs.push(dir.join("kernel"));
            up = dir.parent();
        }
    }
    dirs
}

/// The first directory in `dirs` that holds the component.
#[cfg(all(feature = "wit-kernel", not(target_family = "wasm")))]
fn locate_component_in(dirs: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(COMPONENT_NAME))
        .find(|path| path.is_file())
}

/// The linked kernel, on a target that has one.
///
/// A wasm build has no linked OCCT (its Door 3 is the WIT component), so it
/// answers with [`ferrocad_geom::NullBackend`]; the browser installs the real
/// kernel via `ferrocad_shell_web::install_wit_kernel` before this is reached.
fn native_kernel() -> Arc<dyn GeometryBackend> {
    #[cfg(not(target_family = "wasm"))]
    {
        Arc::new(OcctBackend::new())
    }
    #[cfg(target_family = "wasm")]
    {
        Arc::new(ferrocad_geom::NullBackend)
    }
}

#[cfg(all(test, feature = "wit-kernel", not(target_family = "wasm")))]
mod wit_kernel_tests {
    use ferrocad_geom::Capabilities;

    #[test]
    fn the_component_is_found_in_a_kernel_directory() {
        let dir = std::env::temp_dir().join(format!("ferrocad-component-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the temp directory");
        let component = dir.join(super::COMPONENT_NAME);
        std::fs::write(&component, b"not a real component").expect("write the component");

        // The edition layout: the component beside the raw pair in
        // `lib/ferrocad/kernel` (or `target/kernel` in a checkout).
        assert_eq!(super::locate_component_in(&[dir.clone()]), Some(component));
        assert_eq!(super::locate_component_in(&[dir.join("absent")]), None);

        std::fs::remove_dir_all(&dir).expect("remove the temp directory");
    }

    #[test]
    fn the_wit_kernel_loads_a_box() {
        let Some(kernel) = super::wit_kernel().expect("load the geometry component") else {
            eprintln!("skipping: no ferrocad_geometry.component.wasm");
            return;
        };
        let shape = kernel.make_box(10.0, 10.0, 10.0).expect("make_box");
        assert!(kernel.bounds(&shape).is_some(), "bounds");
        assert!(kernel.capabilities().contains(Capabilities::BOOLEANS));
    }
}

/// Register the selected kernel with `ferrocad_part` before anything else can.
///
/// Call this from the host's boot, ahead of the first script or document question:
/// `ferrocad_part` keeps the first backend it is given, so a `Part.call` that ran
/// first would pin linked OCCT and make the selection moot.
pub fn install_kernel(choice: Option<GeometryKernel>) {
    ferrocad_part::register(resolve_kernel(choice));
}

/// The one startup document both hosts boot.
///
/// It is the same checked-in archive `python/ferrocad_shell.bootstrap` opens on the
/// desktop, embedded so a host with no `python/` tree on disk (the browser) still
/// boots the identical document name, object tree and shape.
const SAMPLE_FCSTD: &[u8] = ferrocad_python_payload::SAMPLE_FCSTD;

/// The tessellation tolerance, in millimetres (the probe's).
///
/// It is `ferrocad_part::DISPLAY_DEFLECTION` so the document half and a display hook
/// share one memo entry per shape (see that constant).
pub const TOLERANCE: f64 = ferrocad_part::DISPLAY_DEFLECTION;

/// Part, computed by OCCT, behind [`DocumentBackend`].
///
/// This is the whole of the crate's engine: everything else about the document half
/// is kernel-free and lives in `ferrocad_shell_doc`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PartEngine;

impl PartEngine {
    /// A backend that owns its own sample document (the browser and the tests).
    ///
    /// In a wasm build this must run after the module's static constructors
    /// (`__wasm_call_ctors`): the kernel's C++ runtime has to be initialised before
    /// the first call.
    pub fn backend() -> DocumentBackend {
        DocumentBackend::with_engine(PartEngine)
    }

    /// A backend over the process-wide registry `ferrocad_py` binds to.
    pub fn shared_backend() -> DocumentBackend {
        DocumentBackend::from_shared_registry_with(PartEngine)
    }
}

impl DocumentEngine for PartEngine {
    fn kernel(&self) -> &'static str {
        "OCCT"
    }

    fn register_types(&self) {
        // Registration is idempotent (`ferrocad_part` keeps the first backend), so an
        // opened file and the embedded sample take the same path — and a host that
        // installed the sandboxed kernel first keeps it.
        ferrocad_part::register(resolve_kernel(None));
    }

    fn sample(&self) -> (Document, Option<String>) {
        match self.decode(SAMPLE_FCSTD) {
            Ok(document) => {
                log_shapes(&document);
                (document, None)
            }
            Err(error) => {
                log::error!("ferrocad: the sample document did not build: {error}");
                (Document::new(), Some(error))
            }
        }
    }

    fn mesh(
        &self,
        object: &DocumentObject,
    ) -> Option<Result<(Arc<Tessellation>, Placement), String>> {
        // A document object with no stored shape draws nothing; one with a shape the
        // kernel cannot mesh is an error the sync reports against the object.
        let property = object.properties.get("Shape").and_then(shape_of)?;
        if property.shape().is_none() {
            return None;
        }
        // The property memoises: a sync of an unchanged document copies, it does not
        // re-mesh. `tessellate_rigid` hands back the frame the mesh was built in plus
        // the move that places it — the rows stay identical across a move, so the
        // viewport patches packet transforms instead of re-emitting every vertex. The
        // memo's `Arc` is what crosses the seam.
        Some(
            property
                .tessellate_rigid(TOLERANCE, TessellationOptions::default().angular_deflection)
                .map_err(|error| error.to_string()),
        )
    }

    fn dress_up(
        &self,
        document: &mut Document,
        object: &str,
        feature: &str,
        edge: &str,
        first: f64,
        second: f64,
        fillet: bool,
    ) -> Result<Vec<ObjectId>, String> {
        let type_id = if fillet { FILLET_TYPE } else { CHAMFER_TYPE };
        let id = match document.get_by_name(feature) {
            Some(id) => id,
            None => document.add_object(feature, type_id),
        };
        document.set_property(
            id,
            "Base",
            Property::LinkSub(object.to_string(), vec![edge.to_string()]),
        )?;
        if fillet {
            document.set_property(id, "Radius", length(first))?;
        } else {
            document.set_property(id, "Distance", length(first))?;
            document.set_property(id, "Distance2", length(second))?;
        }
        document.recompute()
    }

    fn push_pull(
        &self,
        document: &mut Document,
        object: &str,
        extrusion_name: &str,
        feature_name: &str,
        face: &str,
        distance: f64,
    ) -> Result<Vec<ObjectId>, String> {
        let outward = distance > 0.0;
        let Some(base) = document.get_by_name(object) else {
            return Err(format!("no object {object}"));
        };
        // The face's outward normal, in the frame its shape is stored in.
        let shape = document
            .object(base)
            .and_then(|object| object.properties.get("Shape"))
            .and_then(shape_of)
            .and_then(|property| property.shape())
            .ok_or_else(|| format!("{object} has no shape"))?;
        let face_shape = backend()
            .resolve(&shape, face)
            .ok_or_else(|| format!("{object} has no sub-shape {face}"))?;
        let normal = backend()
            .planar_normal(&face_shape)
            .ok_or_else(|| format!("{face} is not a planar face"))?;

        let extrusion = match document.get_by_name(extrusion_name) {
            Some(id) => id,
            None => document.add_object(extrusion_name, EXTRUSION_TYPE),
        };
        document.set_property(
            extrusion,
            "Base",
            Property::LinkSub(object.to_string(), vec![face.to_string()]),
        )?;
        document.set_property(extrusion, "Dir", Property::Vector(normal))?;
        document.set_property(extrusion, "Solid", Property::Bool(true))?;
        document.set_property(extrusion, "LengthFwd", Property::Float(distance.abs()))?;
        document.set_property(extrusion, "Reversed", Property::Bool(!outward))?;
        // The boolean is what is drawn; the sweep is scaffolding.
        hide_object(document, extrusion, Some(false));

        let feature_type = if outward { FUSE_TYPE } else { CUT_TYPE };
        let feature = match document.get_by_name(feature_name) {
            Some(id) => id,
            None => document.add_object(feature_name, feature_type),
        };
        document.set_property(feature, "Base", Property::Link(object.to_string()))?;
        document.set_property(feature, "Tool", Property::Link(extrusion_name.to_string()))?;
        document.recompute()
    }
}

impl PartEngine {
    /// Decode a saved document, registering Part first.
    fn decode(&self, bytes: &[u8]) -> Result<Document, String> {
        self.register_types();
        let saved = ferrocad_core::fcstd::decode_fcstd(bytes).map_err(|error| error.to_string())?;
        let mut document = Document::from_saved(&saved);
        document.recompute()?;
        Ok(document)
    }
}

/// A millimetre length as the property a Part feature stores (`App::PropertyLength`).
fn length(value: f64) -> Property {
    Property::Quantity(Quantity::new(value, Unit::Millimeter))
}

/// Report the sample document's shapes: one line per tessellated object.
///
/// A feature the kernel refuses keeps its last good shape and records why; that is
/// document state, so it is logged rather than treated as a failed boot. The triangle
/// counts are the probe's "40 triangles" baseline, and make a silent tessellation
/// change visible in the browser console.
fn log_shapes(document: &Document) {
    let backend = backend();
    for id in document.object_ids() {
        let Some(object) = document.object(id) else {
            continue;
        };
        if object.invalid {
            log::warn!(
                "ferrocad: {} is invalid: {}",
                object.name,
                object.error.as_deref().unwrap_or("no reason recorded")
            );
        }
        let Some(shape) = object
            .properties
            .get("Shape")
            .and_then(shape_of)
            .and_then(|property| property.shape())
        else {
            continue;
        };
        match backend.tessellate(&shape, &TessellationOptions::absolute(TOLERANCE)) {
            Ok(mesh) => log::info!(
                "ferrocad: {} · {} triangles, {} edges",
                object.name,
                mesh.triangles.len() / 3,
                mesh.edges.len() / 2
            ),
            Err(error) => log::error!("ferrocad: {} did not tessellate: {error}", object.name),
        }
    }
}
