//! The host-facing kernel ABI: `alloc`, `dealloc` and `invoke` (spec §3).
//!
//! This is the real transport the desktop host uses. The spike exports in
//! `lib.rs` exist to exercise the link; the host talks to this module.
//!
//! Shapes never leave linear memory. `invoke` returns a `ShapeId` into
//! [`SHAPES`]; the host's `Shape` handle sends `Op::DropShape` when its last
//! clone is dropped.

use std::sync::Mutex;

use ferrocad_geom::{
    ElementKind, ElementRef, GeomError, GeometryBackend, Shape, TessellationOptions,
};
use ferrocad_occt::OcctBackend;
use ferrocad_occt_wasm_abi as abi;

/// The opaque shape arena. `None` marks a dropped id; ids are never reused so a
/// stale host handle cannot observe an unrelated shape.
static SHAPES: Mutex<Vec<Option<Shape>>> = Mutex::new(Vec::new());

fn arena() -> std::sync::MutexGuard<'static, Vec<Option<Shape>>> {
    SHAPES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn insert(shape: Shape) -> u32 {
    let mut shapes = arena();
    shapes.push(Some(shape));
    (shapes.len() - 1) as u32
}

fn get(id: u32) -> Result<Shape, abi::WireError> {
    arena()
        .get(id as usize)
        .and_then(|slot| slot.as_ref())
        .cloned()
        .ok_or(abi::WireError("unknown shape id"))
}

fn drop_shape(id: u32) {
    if let Some(slot) = arena().get_mut(id as usize) {
        *slot = None;
    }
}

fn layout(len: usize) -> std::alloc::Layout {
    // SAFETY: every caller passes a non-zero length.
    unsafe { std::alloc::Layout::from_size_align_unchecked(len, 1) }
}

/// Allocate `len` bytes in kernel memory for the host to write a request into.
///
/// The host frees it with [`dealloc`] after `invoke` returns.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: u32) -> u32 {
    if len == 0 {
        return 0;
    }
    // SAFETY: the layout is non-zero and alignment 1; the host owns the buffer
    // until it calls `dealloc`.
    unsafe { std::alloc::alloc(layout(len as usize)) as u32 }
}

/// Free a buffer [`alloc`] returned.
///
/// # Safety
///
/// `ptr` must come from [`alloc`] with the same `len`, and not be used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(ptr: u32, len: u32) {
    if ptr != 0 && len != 0 {
        // SAFETY: the caller guarantees the pointer and length came from `alloc`.
        unsafe { std::alloc::dealloc(ptr as *mut u8, layout(len as usize)) };
    }
}

/// The wire framing version this guest implements.
///
/// The host fails closed when it does not match its own
/// [`abi::ABI_VERSION`], which lets it swap a different kernel `.wasm` at
/// runtime without recompiling while refusing an incompatible framing.
#[unsafe(no_mangle)]
pub extern "C" fn abi_version() -> u32 {
    u32::from(abi::ABI_VERSION)
}

/// Run one operation. Returns `(ptr << 32) | len` for a response buffer the host
/// copies out and frees.
#[unsafe(no_mangle)]
pub extern "C" fn invoke(op_id: u32, req_ptr: u32, req_len: u32) -> u64 {
    let request: &[u8] = if req_len == 0 {
        &[]
    } else {
        // SAFETY: the host allocated `req_len` bytes at `req_ptr` and has not
        // freed them.
        unsafe { std::slice::from_raw_parts(req_ptr as *const u8, req_len as usize) }
    };
    let response = dispatch(op_id, request);
    let len = response.len() as u32;
    let ptr = alloc(len);
    if ptr != 0 && len != 0 {
        // SAFETY: `ptr` is `len` bytes we just allocated; the source is `len` bytes.
        unsafe { std::ptr::copy_nonoverlapping(response.as_ptr(), ptr as *mut u8, len as usize) };
    }
    abi::pack(ptr, len)
}

fn dispatch(op_id: u32, request: &[u8]) -> Vec<u8> {
    let Some(op) = abi::Op::from_u32(op_id) else {
        // A newer host calling an older module: report it as unsupported so the
        // host can degrade to `GeomError::UnsupportedOperation` instead of a
        // kernel failure (or a trap).
        return abi::unsupported();
    };
    // `OcctBackend` is a `Copy` zero-sized type (`pub struct OcctBackend;`), so
    // this is free and carries no per-instance state. Phases that need state
    // (tolerances, caches) must move it into this guest module, not onto the
    // backend value.
    let backend = OcctBackend::new();
    match op {
        abi::Op::Ping => abi::ok(&[abi::ABI_VERSION]),
        abi::Op::MakeBox => run(|| {
            let mut reader = abi::Reader::new(request);
            let length = reader.f64().map_err(wire)?;
            let width = reader.f64().map_err(wire)?;
            let height = reader.f64().map_err(wire)?;
            let shape = backend.make_box(length, width, height).map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::Tessellate => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let options = TessellationOptions {
                linear_deflection: reader.opt_f64().map_err(wire)?,
                angular_deflection: reader.f64().map_err(wire)?,
                relative: reader.u8().map_err(wire)? != 0,
            };
            let mesh = backend.tessellate(&shape, &options).map_err(geom)?;
            Ok(abi::encode_tessellation(&mesh))
        }),
        abi::Op::DropShape => run(|| {
            let mut reader = abi::Reader::new(request);
            drop_shape(reader.u32().map_err(wire)?);
            Ok(Vec::new())
        }),
        abi::Op::Fuse | abi::Op::Cut => run(|| {
            let mut reader = abi::Reader::new(request);
            let a = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let b = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let tolerance = reader.f64().map_err(wire)?;
            let result = if op == abi::Op::Fuse {
                backend.fuse(&a, &b, tolerance)
            } else {
                backend.cut(&a, &b, tolerance)
            }
            .map_err(geom)?;
            Ok(shape_id(result.shape))
        }),
        abi::Op::SaveShape => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            Ok(backend.save_shape(&shape))
        }),
        abi::Op::LoadShape => run(|| {
            let mut reader = abi::Reader::new(request);
            let bytes = reader.raw_bytes().map_err(wire)?;
            let shape = backend
                .load_shape(&bytes)
                .ok_or_else(|| "invalid BRep bytes".to_string())?;
            Ok(shape_id(shape))
        }),
        abi::Op::Fillet => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let count = reader.u32().map_err(wire)?;
            let available = backend.elements(&shape, ElementKind::Edge);
            let mut edges = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let name = reader.string().map_err(wire)?;
                let edge = available
                    .iter()
                    .find(|element| element.name == name)
                    .map(|element| ElementRef {
                        shape: element.shape.clone(),
                        name: element.name.clone(),
                    })
                    .ok_or_else(|| format!("unknown edge {name}"))?;
                edges.push(edge);
            }
            let radius = reader.f64().map_err(wire)?;
            let result = backend.fillet(&shape, &edges, radius).map_err(geom)?;
            Ok(shape_id(result.shape))
        }),
        abi::Op::Resolve => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let name = reader.string().map_err(wire)?;
            let mut writer = abi::Writer::new();
            match backend.resolve(&shape, &name) {
                Some(resolved) => {
                    writer.u8(1).u32(insert(resolved));
                }
                None => {
                    writer.u8(0);
                }
            }
            Ok(writer.finish())
        }),
        abi::Op::Elements => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let kind = kind_from_code(reader.u8().map_err(wire)?)
                .ok_or_else(|| "unknown element kind".to_string())?;
            let elements = backend.elements(&shape, kind);
            let mut writer = abi::Writer::new();
            writer.u32(elements.len() as u32);
            for element in elements {
                writer.string(&element.name).u32(insert(element.shape));
            }
            Ok(writer.finish())
        }),
        abi::Op::StepBytes => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            backend.step_bytes(&shape).map_err(geom)
        }),
        abi::Op::FromStepBytes => run(|| {
            let mut reader = abi::Reader::new(request);
            let bytes = reader.raw_bytes().map_err(wire)?;
            let shape = backend.from_step_bytes(&bytes).map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::Place | abi::Op::Relocate => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let placement = abi::read_placement(&mut reader).map_err(wire)?;
            let moved = if op == abi::Op::Place {
                backend.place(&shape, &placement)
            } else {
                backend.relocate(&shape, &placement)
            }
            .map_err(geom)?;
            Ok(shape_id(moved))
        }),
        abi::Op::MassProperties => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let mut writer = abi::Writer::new();
            match backend.mass_properties(&shape) {
                Some(mass) => {
                    writer
                        .u8(1)
                        .f64(mass.length)
                        .f64(mass.area)
                        .f64(mass.volume)
                        .f64(mass.center_of_mass.x)
                        .f64(mass.center_of_mass.y)
                        .f64(mass.center_of_mass.z);
                }
                None => {
                    writer.u8(0);
                }
            }
            Ok(writer.finish())
        }),
        abi::Op::Bounds => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let mut writer = abi::Writer::new();
            match backend.bounds(&shape) {
                Some((min, max)) => {
                    writer
                        .u8(1)
                        .f64(min.x)
                        .f64(min.y)
                        .f64(min.z)
                        .f64(max.x)
                        .f64(max.y)
                        .f64(max.z);
                }
                None => {
                    writer.u8(0);
                }
            }
            Ok(writer.finish())
        }),
        abi::Op::StaticMoments => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let mut writer = abi::Writer::new();
            match backend.static_moments(&shape) {
                Some([x, y, z]) => {
                    writer.u8(1).f64(x).f64(y).f64(z);
                }
                None => {
                    writer.u8(0);
                }
            }
            Ok(writer.finish())
        }),
        abi::Op::InertiaMatrix => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let mut writer = abi::Writer::new();
            match backend.inertia_matrix(&shape) {
                Some(matrix) => {
                    writer.u8(1);
                    for component in matrix.m {
                        writer.f64(component);
                    }
                }
                None => {
                    writer.u8(0);
                }
            }
            Ok(writer.finish())
        }),
        abi::Op::OptimalBounds => run(|| {
            let mut reader = abi::Reader::new(request);
            let shape = get(reader.u32().map_err(wire)?).map_err(wire)?;
            let use_triangulation = reader.u8().map_err(wire)? != 0;
            let use_tolerance = reader.u8().map_err(wire)? != 0;
            let mut writer = abi::Writer::new();
            match backend.optimal_bounds(&shape, use_triangulation, use_tolerance) {
                Some((min, max)) => {
                    writer
                        .u8(1)
                        .f64(min.x)
                        .f64(min.y)
                        .f64(min.z)
                        .f64(max.x)
                        .f64(max.y)
                        .f64(max.z);
                }
                None => {
                    writer.u8(0);
                }
            }
            Ok(writer.finish())
        }),
    }
}

fn kind_from_code(code: u8) -> Option<ElementKind> {
    match code {
        0 => Some(ElementKind::Solid),
        1 => Some(ElementKind::Shell),
        2 => Some(ElementKind::Face),
        3 => Some(ElementKind::Wire),
        4 => Some(ElementKind::Edge),
        5 => Some(ElementKind::Vertex),
        _ => None,
    }
}

fn shape_id(shape: Shape) -> Vec<u8> {
    let mut writer = abi::Writer::new();
    writer.u32(insert(shape));
    writer.finish()
}

fn run(body: impl FnOnce() -> Result<Vec<u8>, String>) -> Vec<u8> {
    match body() {
        Ok(body) => abi::ok(&body),
        Err(message) => abi::error(&message),
    }
}

fn wire(error: abi::WireError) -> String {
    error.to_string()
}

fn geom(error: GeomError) -> String {
    error.to_string()
}
