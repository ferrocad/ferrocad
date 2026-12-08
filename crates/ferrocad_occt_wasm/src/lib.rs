//! The sandboxed OCCT wasm guest.
//!
//! Bundles `ferrocad_occt` (Layer 3A), the `ferrocad_occt_cxx` bridge
//! (Layer 2) and OCCT (Layer 1), and exports `alloc`/`dealloc`/`invoke` for the
//! Layer 3B host. The spike exports below are the link harness.
//! It exercises the full path a browser app needs: acquire the kernel, build
//! geometry, run a real operation, tessellate. The exports use the plain C ABI
//! so the module can be driven without wasm-bindgen.
//!
//! ```text
//! occt_init()                  // once, before anything else
//! filleted_box_triangles()     // triangles of a filleted 10 mm box, 0 on error
//! ```
//!
//! The host ABI is the separate `alloc`/`dealloc`/`invoke` pair in
//! [`kernel_abi`]; the exports below are the link/spike harness.
//!
//! With `--features spike` it also exports the pre-implementation harness:
//!
//! ```text
//! foreign_edge_error()         // 1 when MakeFillet::Build rejects a foreign edge
//! safe_foreign_edge_error()    // 3 when the safe API rejects it before OCCT
//! null_handle_error()          // 1 when a null handle is reported as an error
//! step_roundtrip_triangles()   // 12 when in-memory STEP round-trips a box
//! spike_run()                  // packed result of the whole sequence
//! ```

use ferrocad_geom::{ElementKind, GeomError, GeometryBackend, Tessellation, TessellationOptions};
use ferrocad_occt::OcctBackend;
#[cfg(feature = "spike")]
use ferrocad_occt::OcctError;
#[cfg(feature = "spike")]
use opencascade_sys as ffi;
#[cfg(feature = "spike")]
use opencascade_sys::top_abs::TopAbs_ShapeEnum;

// The raw `alloc`/`invoke` transport (Door 2). Retired as a runtime; it survives
// for the conformance/bench harness, so the product WIT component builds with
// `--no-default-features` and does not compile it (or its wire crate).
#[cfg(feature = "raw-abi")]
mod kernel_abi;

// The product WIT guest's arena. It is separate from `kernel_abi` so the
// component does not pull in the raw ABI.
#[cfg(all(target_arch = "wasm32", feature = "geometry-wit"))]
mod arena;

// The WIT bench guest. Off by default: the shipped kernel and every native
// build are unchanged; only the component bench enables this, on wasm32.
#[cfg(all(target_arch = "wasm32", feature = "guest-wit"))]
mod guest_wit;

// The product geometry world. Exactly one WIT world may be embedded in a
// build, so `guest-wit` (bench) and `geometry-wit` (product) are exclusive.
#[cfg(all(target_arch = "wasm32", feature = "geometry-wit"))]
mod geometry_wit;

#[cfg(all(feature = "guest-wit", feature = "geometry-wit"))]
compile_error!("enable only one of `guest-wit` (bench) and `geometry-wit` (product)");

unsafe extern "C" {
    /// Emitted by wasm-ld: runs the module's static constructors. OCCT's C++
    /// initialisers must run before any kernel call.
    #[cfg(target_arch = "wasm32")]
    fn __wasm_call_ctors();
}

/// Run the module's constructors. Call once, before any other export.
///
/// On non-wasm targets this is a no-op, so the crate still builds natively.
#[unsafe(no_mangle)]
pub extern "C" fn occt_init() {
    // The stubs are referenced from OCCT's objects by name, so retaining them is
    // what keeps the final module free of WASI imports.
    ferrocad_wasm::install();
    // SAFETY: wasm-ld emits this symbol for every linked module, and calling it
    // more than once is harmless.
    #[cfg(target_arch = "wasm32")]
    unsafe {
        __wasm_call_ctors()
    };
}

/// Build a 10 mm box, fillet one edge, and return the tessellated triangle
/// count. `0` means the operation failed.
#[unsafe(no_mangle)]
pub extern "C" fn filleted_box_triangles() -> u32 {
    match filleted_box() {
        Ok(mesh) => (mesh.triangles.len() / 3) as u32,
        Err(_) => 0,
    }
}

/// Pass an edge from another shape to `MakeFillet::Build` through the safe API.
///
/// The backend's policy rejects the edge before calling OCCT, so this returns 3
/// (`InvalidInput`). Kept as the contrast to the low-level kernel case.
#[cfg(feature = "spike")]
#[unsafe(no_mangle)]
pub extern "C" fn safe_foreign_edge_error() -> u32 {
    match foreign_edge_safe() {
        Ok(()) => 0,
        Err(error) => occt_error_code(&error),
    }
}

/// Pass an edge from another shape directly to `BRepFilletAPI_MakeFillet::Build`.
///
/// Returns 1 when OCCT's `Standard_Failure` reaches the bridge and is translated
/// into `Err`, 0 if the build unexpectedly succeeds, 2 if no edge was found.
#[cfg(feature = "spike")]
#[unsafe(no_mangle)]
pub extern "C" fn foreign_edge_error() -> u32 {
    let origin = ffi::gp::new_point(0.0, 0.0, 0.0);
    let mut cube = ffi::b_rep_prim_api::BRepPrimAPI_MakeBox_new(&origin, 10.0, 10.0, 10.0)
        .expect("a box constructor");
    let cube_shape =
        ffi::b_rep_prim_api::BRepPrimAPI_MakeBox_shape(cube.pin_mut()).expect("a box shape");

    let mut other = ffi::b_rep_prim_api::BRepPrimAPI_MakeBox_new(&origin, 5.0, 5.0, 5.0)
        .expect("a box constructor");
    let other_shape =
        ffi::b_rep_prim_api::BRepPrimAPI_MakeBox_shape(other.pin_mut()).expect("a box shape");
    let explorer = ffi::top_exp::TopExp_Explorer_new(&other_shape, TopAbs_ShapeEnum::TopAbs_EDGE);
    if !explorer.More() {
        return 2;
    }
    let edge_shape = ffi::topo_ds::TopoDS_Shape_to_owned(explorer.Current());
    let edge = ffi::topo_ds::TopoDS::Edge(&edge_shape);

    let mut fillet = ffi::b_rep_fillet_api::BRepFilletAPI_MakeFillet_new(&cube_shape);
    fillet.pin_mut().add_edge(1.0, edge);
    match ffi::b_rep_fillet_api::BRepFilletAPI_MakeFillet_build(fillet.pin_mut()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// Dereference a null `Handle_Poly_Triangulation`.
///
/// Returns 0 if the binding unexpectedly succeeds and 1 if it reports the null
/// handle as an `Err` instead of trapping.
#[cfg(feature = "spike")]
#[unsafe(no_mangle)]
pub extern "C" fn null_handle_error() -> u32 {
    let handle = ffi::poly::Handle_Poly_Triangulation_new(cxx::UniquePtr::null());
    match ffi::poly::Handle_Poly_Triangulation_Get(&handle) {
        Ok(_) => 0,
        Err(_) => 1,
    }
}

/// Write a box to in-memory STEP and read it back, then tessellate.
///
/// Returns the triangle count (12 for a box) or 0 on failure. This forces the
/// STEP reader/writer into the module so its payload cost is measurable. On
/// failure the message is kept for [`step_error_ptr`]/[`step_error_len`].
#[cfg(feature = "spike")]
#[unsafe(no_mangle)]
pub extern "C" fn step_roundtrip_triangles() -> u32 {
    occt_init();
    match step_roundtrip() {
        Ok(triangles) => triangles,
        Err(error) => {
            record_step_error(&error.to_string());
            0
        }
    }
}

/// The message from the last failed STEP round-trip, as a pointer into linear
/// memory. Read `step_error_len()` bytes from it immediately: the buffer is
/// reused by the next failure and is not otherwise stable.
#[cfg(feature = "spike")]
static STEP_ERROR: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

#[cfg(feature = "spike")]
fn record_step_error(message: &str) {
    if let Ok(mut buffer) = STEP_ERROR.lock() {
        buffer.clear();
        buffer.extend_from_slice(message.as_bytes());
    }
}

#[cfg(feature = "spike")]
#[unsafe(no_mangle)]
pub extern "C" fn step_error_ptr() -> u32 {
    STEP_ERROR
        .lock()
        .map(|buffer| buffer.as_ptr() as u32)
        .unwrap_or(0)
}

#[cfg(feature = "spike")]
#[unsafe(no_mangle)]
pub extern "C" fn step_error_len() -> u32 {
    STEP_ERROR
        .lock()
        .map(|buffer| buffer.len() as u32)
        .unwrap_or(0)
}

/// Run the whole spike sequence in one instance for CLI hosts.
///
/// Packed result: bits 0-31 = first triangle count, 32-39 = kernel foreign-edge
/// code, 40-47 = safe foreign-edge code, 48-55 = null-handle code, 56-63 =
/// triangle count after the error calls.
#[cfg(feature = "spike")]
#[unsafe(no_mangle)]
pub extern "C" fn spike_run() -> u64 {
    occt_init();
    let first = filleted_box_triangles() as u64;
    let kernel_foreign = foreign_edge_error() as u64;
    let safe_foreign = safe_foreign_edge_error() as u64;
    let null_handle = null_handle_error() as u64;
    let after = filleted_box_triangles() as u64;
    first | (kernel_foreign << 32) | (safe_foreign << 40) | (null_handle << 48) | (after << 56)
}

fn filleted_box() -> Result<Tessellation, GeomError> {
    let backend = OcctBackend::new();
    let shape = backend.make_box(10.0, 10.0, 10.0)?;
    let edges = backend.elements(&shape, ElementKind::Edge);
    let edge = edges.first().ok_or("the box has no edges")?;
    let filleted = backend.fillet(&shape, std::slice::from_ref(edge), 1.0)?;
    Ok(backend.tessellate(&filleted.shape, &TessellationOptions::absolute(0.2))?)
}

#[cfg(feature = "spike")]
fn foreign_edge_safe() -> Result<(), GeomError> {
    let backend = OcctBackend::new();
    let cube = backend.make_box(10.0, 10.0, 10.0)?;
    let other = backend.make_box(5.0, 5.0, 5.0)?;
    let edges = backend.elements(&other, ElementKind::Edge);
    let edge = edges.first().ok_or("the second box has no edges")?;
    backend.fillet(&cube, std::slice::from_ref(edge), 1.0)?;
    Ok(())
}

#[cfg(feature = "spike")]
fn step_roundtrip() -> Result<u32, GeomError> {
    let backend = OcctBackend::new();
    let shape = backend.make_box(10.0, 10.0, 10.0)?;
    let bytes = backend.step_bytes(&shape)?;
    let imported = backend.from_step_bytes(&bytes)?;
    let mesh = backend.tessellate(&imported, &TessellationOptions::absolute(0.2))?;
    Ok((mesh.triangles.len() / 3) as u32)
}

#[cfg(feature = "spike")]
fn occt_error_code(error: &GeomError) -> u32 {
    match error.downcast_ref::<OcctError>() {
        Some(OcctError::Exception { .. }) => 1,
        Some(OcctError::NotDone { .. }) => 2,
        Some(OcctError::InvalidInput { .. }) => 3,
        Some(OcctError::WrongBackend) => 4,
        None => 5,
    }
}
