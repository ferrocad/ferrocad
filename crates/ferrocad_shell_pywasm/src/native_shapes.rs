//! `Part`, `Mesh` and `MeshPart` for RustPython, over the OCCT kernel (B18b item 2).
//!
//! The desktop's `Part` is `ferrocad_part_py`, a PyO3 extension. `wasm32-unknown-unknown`
//! has no C ABI to load it with, so the browser's interpreter gets a **binding**, not a
//! second implementation: every class here wraps the same `ferrocad_geom::Shape` and calls
//! the same [`GeometryBackend`] the document half uses, so a script's box and a document's
//! `Part::Box` are one kernel, one shape type, one set of answers.
//!
//! The kernel is **OCCT**, injected once per process exactly as
//! `ferrocad_shell_rust` injects it for the document half. A host that composes only the
//! script half (a test) gets it registered here; the registration is idempotent, so the
//! browser's document half and this module never disagree about which backend is live.
//!
//! # The surface
//!
//! - `Part.makeBox` / `makeCylinder` / `makeSphere` / `makeCone` / `makeCompound`
//! - `Part.Wire(edges)` / `Part.Face(wires)` / `Part.makePolygon(points, closed=False)`
//! - `Part.Shape`: `Volume`, `Area`, `CenterOfMass`, `BoundBox`, `ShapeType`, `isValid()`,
//!   `isNull()`, the topology getters (`Faces`, `Edges`, `Vertexes`, `Solids`, `Shells`,
//!   `Wires`), the B-Rep explorer (`Surface`, `Curve`), `Placement`, `cut`/`fuse`/`common`,
//!   `translate`/`rotate`, `tessellate`
//! - `Part.Surface` / `Part.Curve`: the kernel's classification of a face or an edge, with
//!   the analytic frame (`Location`/`Axis`/`Radius`/`SemiAngle`/…) on the kinds that have
//!   it and `AttributeError` on the ones that do not, as upstream's per-kind classes do
//! - `Part.show(shape, name="Shape")`: a `Part::Feature` in the active document, which is
//!   the write that makes a standalone shape part of the model
//! - `Mesh.Mesh()` / `Mesh.Mesh(shape)`: points and facets, `Area`, `Volume`, `isSolid()`,
//!   `isValid()`, `BoundBox`, `Points`, `Facets`, `countPoints()`, `countFacets()`
//! - `MeshPart.meshFromShape(Shape=…, LinearDeflection=…, AngularDeflection=…)`
//!
//! Two cuts are stated rather than discovered: `Shape.Placement` is a value, not the
//! CPython binding's live view (`shape.Placement.Base.x = …` writes back there; here the
//! whole placement is assigned), and the interactive stage is not here (it is
//! `native_stage`). The geometry a script creates here is real: it is the kernel the
//! viewport draws.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use ferrocad_geom::{ElementKind, GeometryBackend, Shape};
use ferrocad_occt::OcctBackend;
use rustpython_vm::builtins::PyStrRef;
use rustpython_vm::function::{FuncArgs, OptionalArg};
use rustpython_vm::{PyObjectRef, PyResult, VirtualMachine, pymodule};

pub(crate) use mesh::module_def as mesh_module_def;
pub(crate) use mesh_part::module_def as mesh_part_module_def;
pub(crate) use part::module_def as part_module_def;

/// The injected geometry backend, registering OCCT the first time any shape is built.
///
/// Idempotent: `ferrocad_part::register` keeps the first backend, so a host that already
/// registered its own (the browser's document half, every edition) keeps it.
fn kernel() -> Arc<dyn GeometryBackend> {
    static READY: OnceLock<()> = OnceLock::new();
    READY.get_or_init(|| ferrocad_part::register(Arc::new(OcctBackend::new())));
    ferrocad_part::backend()
}

/// Register the kernel and the `"part"` namespace at boot.
///
/// `Part` is a builtin module here, and the shared `Part._shared` class reaches geometry
/// through the doorway's `"part"` namespace. The deleted native constructors used to do
/// this lazily on the first `Part.*` call; a host that boots the module must do it itself,
/// or `Part.makeBox` finds no namespace.
pub(crate) fn ensure_kernel() {
    let _ = kernel();
    // The Mesh object type/property and the `"mesh"` namespace. Part and Mesh are
    // separate workbenches; both are composed at boot so a document can hold either.
    ferrocad_mesh::register();
}

thread_local! {
    // The interpreter owns the class objects, so the table is per-thread (the browser
    // runs one interpreter on one thread). A process-wide `Mutex` cannot hold a
    // `PyObjectRef`: it is not `Send`.
    static HANDLE_CLASSES: RefCell<BTreeMap<String, PyObjectRef>> = RefCell::new(BTreeMap::new());
}

pub(crate) fn register_handle_class(tag: String, class: PyObjectRef) {
    HANDLE_CLASSES.with_borrow_mut(|classes| {
        classes.insert(tag, class);
    });
}

/// The shared Python class each handle tag maps to (`"shape"` → `Part.Shape`, …).
///
/// The shared installers register their class here; `native.rs`'s `json_to_py` asks for
/// it when it sees `{"$": tag, "id": N}`, so the interpreter half never names a
/// workbench.
fn handle_class(tag: &str) -> Option<PyObjectRef> {
    HANDLE_CLASSES.with_borrow(|classes| classes.get(tag).cloned())
}

/// Wrap a `{"$": tag, "id": N, …}` handle in the shared class registered for `tag`.
///
/// `None` when no class is registered (a host that never installed the shared
/// wrappers): the caller then keeps the plain dict.
pub(crate) fn wrap_handle(
    map: &serde_json::Map<String, serde_json::Value>,
    vm: &VirtualMachine,
) -> Option<PyObjectRef> {
    let tag = map.get("$").and_then(serde_json::Value::as_str)?;
    let class = handle_class(tag)?;
    let dict = vm.ctx.new_dict();
    for (key, value) in map {
        let value = crate::native::json_to_py(value, vm, true);
        let _ = dict.set_item(key.as_str(), value, vm);
    }
    let from_handle = class.get_attr("_from_handle", vm).ok()?;
    from_handle.call((dict,), vm).ok()
}


/// The active document's handle, with the registry lock released.
pub(crate) fn active_handle() -> Result<ferrocad_core::DocumentHandle, String> {
    let registry = ferrocad_core::application()
        .lock()
        .map_err(|error| format!("the document registry is poisoned: {error}"))?;
    let name = match registry.active() {
        Some(name) => name.to_string(),
        None => return Err("no active document".to_string()),
    };
    registry
        .get(&name)
        .ok_or_else(|| format!("no document {name:?}"))
}

/// The kernel shape a shared `Part._shared.Shape` wraps.
///
/// The shared class is the only `Part.Shape` on this host: it keeps the doorway handle
/// (`{"$": "shape", "id": N}`), so a native entry point resolves the id. `None` for
/// anything that is not a tagged handle.
pub(crate) fn shape_of(value: &PyObjectRef, vm: &VirtualMachine) -> Option<Shape> {
    let id = part::shared_handle_id(value, vm).ok()?;
    ferrocad_part::shape_of_handle(id)
}

/// A kernel shape as the shared `Part._shared.Shape`, parked in the handle table.
///
/// `None` when the interpreter has no shared class (the boot installs it before any
/// script runs; a bare host gets no `obj.Shape` rather than a value of the wrong type).
pub(crate) fn shape_py(shape: Shape, vm: &VirtualMachine) -> Option<PyObjectRef> {
    let id = ferrocad_doc_api::handles::insert(ferrocad_core::ExtensionValue::new(Box::new(
        ferrocad_part::ShapeProperty::new(shape),
    )));
    let handle = vm.ctx.new_dict();
    handle.set_item("$", vm.new_pyobj("shape"), vm).ok()?;
    handle.set_item("id", vm.new_pyobj(id), vm).ok()?;
    let class = vm
        .import("Part", 0)
        .ok()?
        .get_attr("_shared", vm)
        .ok()?
        .get_attr("Shape", vm)
        .ok()?;
    class.call((handle,), vm).ok()
}

/// The B-Rep a document object holds, read from the registry.
pub(crate) fn object_shape(object: &str) -> Option<Shape> {
    let handle = active_handle().ok()?;
    let document = handle.lock().ok()?;
    let id = document.get_by_name(object)?;
    let property = document.object(id)?.properties.get("Shape")?;
    ferrocad_part::shape_of(property)?.shape()
}

/// The `Part.Shape` a document object holds, when the host has the registry.
///
/// This is what makes `document.getObject("Body").Shape` a real shape under RustPython
/// too: the payload carries the property's display text, but the kernel handle lives in
/// the registry the native module owns.
pub(crate) fn shape_py_of(object: &str, vm: &VirtualMachine) -> Option<PyObjectRef> {
    object_shape(object).and_then(|shape| shape_py(shape, vm))
}

/// How many faces the B-Rep a document object holds has, when it holds one.
///
/// `ViewObject.DiffuseColor` answers one colour per face, so it asks the same kernel the
/// `Faces` getter does rather than guessing.
pub(crate) fn object_face_count(object: &str) -> Option<usize> {
    object_shape(object).map(|shape| sub_shapes(&shape, ElementKind::Face).len())
}

/// A write the host cannot serve: a fixed-payload document, or no active one.
fn read_only_error(vm: &VirtualMachine, what: &str) -> rustpython_vm::builtins::PyBaseExceptionRef {
    vm.new_runtime_error(format!(
        "pywasm: {what} is the shell's; this host's document is read-only from Python"
    ))
}

/// Write `shape` into `object`'s `Shape` property (a script's `obj.Shape = …`).
///
/// This is the one typed write the doorway cannot carry: `ferrocad_doc_api` speaks editor
/// text, and a B-Rep is not text. The native module has `ferrocad_core` in process, so it
/// writes the property the way the CPython binding does.
pub(crate) fn set_object_shape(object: &str, shape: Shape) -> Result<(), String> {
    let handle = active_handle()?;
    let mut document = handle
        .lock()
        .map_err(|error| format!("the document is poisoned: {error}"))?;
    let id = document
        .get_by_name(object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    if !document
        .object(id)
        .is_some_and(|object| object.properties.get("Shape").is_some())
    {
        return Err(format!("{object} has no Shape property"));
    }
    document.open_transaction_named(&format!("Set {object}.Shape"));
    if let Err(error) = document.set_property(
        id,
        "Shape",
        ferrocad_part::make_shape_property(ferrocad_part::ShapeProperty::new(shape)),
    ) {
        document.abort_transaction();
        return Err(error);
    }
    document.commit_transaction();
    let _ = document.recompute();
    Ok(())
}

/// Add `shape` to the active document as a `Part::Feature`, answering the object's name.
fn add_feature(shape: Shape, name: &str) -> Result<String, String> {
    let handle = active_handle()?;
    let mut document = handle
        .lock()
        .map_err(|error| format!("the document is poisoned: {error}"))?;
    let object = document.add_object(name, "Part::Feature");
    document.touch(object, false);
    document
        .set_property(
            object,
            "Shape",
            ferrocad_part::make_shape_property(ferrocad_part::ShapeProperty::new(shape)),
        )
        .map_err(|error| format!("Part::Feature: {error}"))?;
    let _ = document.recompute();
    Ok(document
        .object(object)
        .map(|object| object.name.clone())
        .unwrap_or_default())
}

/// The sub-shapes of one kind, in the kernel's order (`Face1`, `Face2`, …).
fn sub_shapes(shape: &Shape, kind: ElementKind) -> Vec<Shape> {
    kernel()
        .elements(shape, kind)
        .into_iter()
        .map(|element| element.shape)
        .collect()
}


#[pymodule(name = "Part")]
mod part {
    #![allow(non_snake_case, non_upper_case_globals)]

    use super::{
        FuncArgs, OptionalArg, PyObjectRef, PyResult, PyStrRef, VirtualMachine, kernel,
    };

    #[pyattr]
    const __version__: &str = env!("CARGO_PKG_VERSION");

    /// The geometry doorway, as `Part.call(request)`.
    ///
    /// The shared Python `Part` class reaches the kernel through this; the verbs are
    /// `ferrocad_part::geometry`'s, so both engines answer one implementation.
    #[pyfunction]
    fn call(request: String) -> String {
        ferrocad_part::geometry::call(&request)
    }

    /// Drop a shape handle by id (`_part_shared.Shape.__del__`).
    ///
    /// The integer form: a finalizer must not build a JSON request, and during
    /// interpreter teardown the module globals it would touch may already be gone.
    #[pyfunction]
    fn _release(id: u64) -> bool {
        ferrocad_part::release_handle(id)
    }

    /// A shared installer registers its Python class for the `{"$": tag}` read path.
    #[pyfunction]
    fn _register_handle(tag: String, class: PyObjectRef) {
        super::register_handle_class(tag, class);
    }

    /// A `[f32; 3]` array as little-endian `bytes`.
    fn points_bytes(points: &[[f32; 3]]) -> Vec<u8> {
        let mut out = Vec::with_capacity(points.len() * 12);
        for point in points {
            for value in point {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out
    }

    /// A `[u32]` array as little-endian `bytes`.
    fn indices_bytes(values: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(values.len() * 4);
        for value in values {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// The `id` of a shared `Part._shared.Shape`'s handle.
    pub(super) fn shared_handle_id(value: &PyObjectRef, vm: &VirtualMachine) -> PyResult<u64> {
        let handle = value
            .get_attr(vm.ctx.intern_str("_handle"), vm)
            .map_err(|_| vm.new_type_error("expected Part.Shape"))?;
        let dict = handle
            .downcast_ref::<rustpython_vm::builtins::PyDict>()
            .ok_or_else(|| vm.new_type_error("expected Part.Shape"))?;
        for (key, item) in dict.items_vec() {
            let Ok(name) = key.try_to_value::<String>(vm) else {
                continue;
            };
            if name == "id" {
                return item.try_to_value::<u64>(vm);
            }
        }
        Err(vm.new_type_error("the shape handle has no id"))
    }

    /// The binary display mesh of a shared `Part.Shape`.
    ///
    /// `_part_shared.Shape.mesh(binary=True)` calls this: the shared class holds a doorway
    /// handle, so it cannot reach the kernel itself. The handle is resolved with the
    /// property behind it and meshed through that property's own cache, so an unchanged
    /// document is a copy rather than a `BRepMesh` pass. The keys and the byte layout are
    /// the desktop's `Shape.mesh(binary=True)`.
    #[pyfunction]
    pub fn _mesh_binary(args: FuncArgs, vm: &VirtualMachine) -> PyResult<PyObjectRef> {
        let value = required(&args, 0, "shape", vm)?;
        let deflection = match argument(&args, 1, "deflection") {
            Some(value) => number(value, "deflection", vm)?,
            None => 0.1,
        };
        let angular = match argument(&args, 2, "angular") {
            Some(value) => number(value, "angular", vm)?,
            None => ferrocad_geom::default_angular_deflection(deflection),
        };
        let options = ferrocad_geom::TessellationOptions {
            linear_deflection: Some(deflection),
            angular_deflection: angular,
            relative: false,
        };

        let id = shared_handle_id(value, vm)?;
        let (shape, cache) = ferrocad_part::shape_and_cache_of_handle(id)
            .ok_or_else(|| vm.new_value_error(format!("released or unknown shape handle {id}")))?;
        cache
            .get_or_build(&shape, deflection, angular, || {
                kernel().tessellate(&shape, &options)
            })
            .map_err(|error| geometry_error(vm, error))?;
        let mesh = cache.placed();

        let dict = vm.ctx.new_dict();
        let arrays = [
            ("positions", points_bytes(&mesh.positions)),
            ("normals", points_bytes(&mesh.normals)),
            ("triangles", indices_bytes(&mesh.triangles)),
            ("triangle_parts", indices_bytes(&mesh.triangle_parts)),
            ("edges", indices_bytes(&mesh.edges)),
            ("segment_parts", indices_bytes(&mesh.segment_parts)),
            ("vertices", indices_bytes(&mesh.vertices)),
            ("vertex_parts", indices_bytes(&mesh.vertex_parts)),
        ];
        for (key, bytes) in arrays {
            dict.set_item(key, vm.ctx.new_bytes(bytes).into(), vm)?;
        }
        let parts: Vec<PyObjectRef> = mesh
            .parts
            .iter()
            .map(|name| vm.ctx.new_str(name.as_str()).into())
            .collect();
        dict.set_item("parts", vm.ctx.new_list(parts).into(), vm)?;
        Ok(dict.into())
    }

    /// The kernel this binding was composed with (the same id the document half reports).
    #[pyattr]
    const _kernel_id: &str = "occt";

    fn geometry_error(
        vm: &VirtualMachine,
        error: ferrocad_geom::GeomError,
    ) -> rustpython_vm::builtins::PyBaseExceptionRef {
        vm.new_value_error(error.to_string())
    }

    /// A positional argument or its keyword (`Part.makeCylinder(radius, height, pnt=…)`).
    fn argument<'a>(args: &'a FuncArgs, index: usize, name: &str) -> Option<&'a PyObjectRef> {
        args.args.get(index).or_else(|| args.kwargs.get(name))
    }

    fn required<'a>(
        args: &'a FuncArgs,
        index: usize,
        name: &str,
        vm: &VirtualMachine,
    ) -> PyResult<&'a PyObjectRef> {
        argument(args, index, name).ok_or_else(|| vm.new_type_error(format!("{name} is required")))
    }

    /// A Python number as `f64`. `int` is accepted, which `f64::try_from_object` is not.
    fn number(value: &PyObjectRef, label: &str, vm: &VirtualMachine) -> PyResult<f64> {
        value
            .try_float(vm)
            .map(|value| value.to_f64())
            .map_err(|_| vm.new_type_error(format!("{label} must be a number")))
    }

    /// `Part.show(shape, name="Shape")`: add the shape to the active document.
    #[pyfunction]
    pub fn show(
        shape: PyObjectRef,
        name: OptionalArg<PyStrRef>,
        vm: &VirtualMachine,
    ) -> PyResult<PyObjectRef> {
        if !crate::document_writes() {
            return Err(super::read_only_error(vm, "adding a shape to the document"));
        }
        let shape = super::shape_of(&shape, vm)
            .ok_or_else(|| vm.new_type_error("expected Part.Shape"))?;
        let name = name
            .into_option()
            .map(|name| name.to_str().unwrap_or_default().to_string())
            .unwrap_or_else(|| "Shape".to_string());
        let object = super::add_feature(shape, &name).map_err(|error| vm.new_value_error(error))?;
        Ok(crate::native::object_named_py(&object, vm).unwrap_or_else(|| vm.ctx.none()))
    }
}

#[pymodule(name = "Mesh")]
mod mesh {
    #![allow(non_snake_case, non_upper_case_globals)]

    use super::PyObjectRef;

    #[pyattr]
    const __version__: &str = env!("CARGO_PKG_VERSION");

    /// The mesh doorway, as `Mesh.call(request)`.
    ///
    /// `_mesh_shared.Mesh` reaches the doorway through this; the verbs are
    /// `ferrocad_mesh::doorway`'s, so both engines answer one implementation.
    #[pyfunction]
    fn call(request: String) -> String {
        ferrocad_mesh::call(&request)
    }

    /// Drop a mesh handle by id (`_mesh_shared.Mesh.__del__`).
    #[pyfunction]
    fn _release(id: u64) -> bool {
        ferrocad_mesh::release_handle(id)
    }

    /// A shared installer registers its Python class for the `{"$": tag}` read path.
    #[pyfunction]
    fn _register_handle(tag: String, class: PyObjectRef) {
        super::register_handle_class(tag, class);
    }

    #[pyattr]
    const _kernel_id: &str = "occt";
}

#[pymodule(name = "MeshPart")]
mod mesh_part {
    #![allow(non_snake_case, non_upper_case_globals)]

    #[pyattr]
    const __version__: &str = env!("CARGO_PKG_VERSION");
}
