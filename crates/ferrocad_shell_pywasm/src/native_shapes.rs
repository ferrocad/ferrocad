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

use std::sync::{Arc, OnceLock};

use ferrocad_core::geometry::Vector3;
use ferrocad_geom::{ElementKind, GeometryBackend, Shape, TessellationOptions};
use ferrocad_occt::OcctBackend;
use rustpython_vm::builtins::PyStrRef;
use rustpython_vm::function::{FuncArgs, OptionalArg};
use rustpython_vm::types::Constructor;
use rustpython_vm::{
    Py, PyObjectRef, PyPayload, PyResult, VirtualMachine, pyclass, pymodule,
};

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

/// A shape's display tessellation.
fn tessellate(
    shape: &Shape,
    linear: f64,
    angular: f64,
) -> Result<ferrocad_geom::Tessellation, String> {
    let options = TessellationOptions {
        linear_deflection: Some(linear),
        angular_deflection: angular,
        ..TessellationOptions::default()
    };
    kernel()
        .tessellate(shape, &options)
        .map_err(|error| error.to_string())
}

/// A triangle mesh from a shape's display tessellation.
///
/// The triangles are welded by coordinate (`from_facet_points`), because the kernel
/// tessellates each face on its own: an unwelded box would be a triangle soup, not the
/// closed mesh a script means by "the mesh of this solid".
fn mesh_from_shape(
    shape: &Shape,
    linear: f64,
    angular: f64,
) -> Result<ferrocad_mesh::Mesh, String> {
    let tessellation = tessellate(shape, linear, angular)?;
    let point = |index: u32| -> Vector3 {
        tessellation
            .positions
            .get(index as usize)
            .map(|[x, y, z]| Vector3::new(*x as f64, *y as f64, *z as f64))
            .unwrap_or_else(Vector3::zero)
    };
    let triangles: Vec<[Vector3; 3]> = tessellation
        .triangles
        .chunks_exact(3)
        .map(|triangle| [point(triangle[0]), point(triangle[1]), point(triangle[2])])
        .collect();
    ferrocad_mesh::Mesh::from_facet_points(&triangles).map_err(|error| format!("{error:?}"))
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

    use std::sync::{Arc, Mutex};

    use super::{
        Constructor, FuncArgs, Py, PyObjectRef, PyPayload, PyResult, VirtualMachine, pyclass,
    };

    #[pyattr]
    const __version__: &str = env!("CARGO_PKG_VERSION");

    /// A triangle mesh: `ferrocad_mesh`'s payload over RustPython.
    #[pyattr]
    #[pyclass(name = "Mesh", module = "Mesh")]
    #[derive(Debug, PyPayload, Clone)]
    pub struct PyMesh {
        inner: Arc<Mutex<ferrocad_mesh::Mesh>>,
    }

    impl PyMesh {
        fn of(mesh: ferrocad_mesh::Mesh) -> Self {
            Self {
                inner: Arc::new(Mutex::new(mesh)),
            }
        }

        fn mesh(&self) -> ferrocad_mesh::Mesh {
            self.inner
                .lock()
                .map(|mesh| mesh.clone())
                .unwrap_or_else(|error| error.into_inner().clone())
        }
    }

    pub(super) fn mesh_py(mesh: ferrocad_mesh::Mesh, vm: &VirtualMachine) -> PyObjectRef {
        PyMesh::of(mesh).into_ref(&vm.ctx).into()
    }

    impl Constructor for PyMesh {
        type Args = FuncArgs;

        /// `Mesh()` (empty) or `Mesh(shape)` (meshed at the display deflection).
        fn py_new(
            _cls: &rustpython_vm::Py<rustpython_vm::builtins::PyType>,
            args: Self::Args,
            vm: &VirtualMachine,
        ) -> PyResult<Self> {
            match args.args.len() {
                0 => Ok(Self::of(ferrocad_mesh::Mesh::empty())),
                1 => {
                    let shape = super::shape_of(&args.args[0], vm)
                        .ok_or_else(|| vm.new_type_error("Mesh(shape) expects a Part.Shape"))?;
                    let mesh = super::mesh_from_shape(&shape, 0.1, 0.5)
                        .map_err(|error| vm.new_value_error(error))?;
                    Ok(Self::of(mesh))
                }
                _ => Err(vm.new_type_error("Mesh() takes 0 or 1 arguments")),
            }
        }
    }

    #[pyclass(with(Constructor))]
    impl PyMesh {
        #[pygetset]
        fn Points(zelf: &Py<Self>, vm: &VirtualMachine) -> PyObjectRef {
            let points: Vec<PyObjectRef> = zelf
                .mesh()
                .points()
                .iter()
                .map(|point| crate::native::vector_py(*point, vm))
                .collect();
            vm.ctx.new_list(points).into()
        }

        #[pygetset]
        fn Facets(zelf: &Py<Self>, vm: &VirtualMachine) -> PyObjectRef {
            let facets: Vec<PyObjectRef> = zelf
                .mesh()
                .facets()
                .iter()
                .map(|[a, b, c]| {
                    vm.ctx
                        .new_tuple(vec![
                            vm.new_pyobj(*a as i64),
                            vm.new_pyobj(*b as i64),
                            vm.new_pyobj(*c as i64),
                        ])
                        .into()
                })
                .collect();
            vm.ctx.new_list(facets).into()
        }

        #[pygetset]
        fn Area(zelf: &Py<Self>) -> f64 {
            zelf.mesh().area()
        }

        #[pygetset]
        fn Volume(zelf: &Py<Self>) -> f64 {
            zelf.mesh().volume()
        }

        #[pygetset]
        fn BoundBox(zelf: &Py<Self>, vm: &VirtualMachine) -> PyObjectRef {
            let bounds = zelf.mesh().placed_bounds();
            crate::native::bound_box_py(bounds.min, bounds.max, vm)
        }

        #[pymethod]
        fn countPoints(zelf: &Py<Self>) -> usize {
            zelf.mesh().count_points()
        }

        #[pymethod]
        fn countFacets(zelf: &Py<Self>) -> usize {
            zelf.mesh().count_facets()
        }

        #[pymethod]
        fn isSolid(zelf: &Py<Self>) -> bool {
            zelf.mesh().is_solid()
        }

        #[pymethod]
        fn isValid(zelf: &Py<Self>) -> bool {
            zelf.mesh().is_valid()
        }
    }
}

#[pymodule(name = "MeshPart")]
mod mesh_part {
    #![allow(non_snake_case, non_upper_case_globals)]

    use super::{FuncArgs, PyObjectRef, PyResult, VirtualMachine};

    /// `MeshPart.meshFromShape(Shape=…, LinearDeflection=0.1, AngularDeflection=0.5)`.
    ///
    /// The shape is taken by keyword (upstream's form) or as the first positional
    /// argument; the two deflections are the kernel's tessellation controls.
    #[pyfunction]
    pub fn meshFromShape(args: FuncArgs, vm: &VirtualMachine) -> PyResult<PyObjectRef> {
        let value = args
            .kwargs
            .get("Shape")
            .cloned()
            .or_else(|| args.args.first().cloned())
            .ok_or_else(|| vm.new_type_error("meshFromShape(Shape=…)"))?;
        let shape = super::shape_of(&value, vm)
            .ok_or_else(|| vm.new_type_error("Shape must be a Part.Shape"))?;
        let linear = match args.kwargs.get("LinearDeflection") {
            Some(value) => value.try_float(vm)?.to_f64(),
            None => 0.1,
        };
        let angular = match args.kwargs.get("AngularDeflection") {
            Some(value) => value.try_float(vm)?.to_f64(),
            None => 0.5,
        };
        let mesh = super::mesh_from_shape(&shape, linear, angular)
            .map_err(|error| vm.new_value_error(error))?;
        Ok(super::mesh::mesh_py(mesh, vm))
    }
}
