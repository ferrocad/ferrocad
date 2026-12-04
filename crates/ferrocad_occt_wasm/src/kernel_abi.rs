//! The host-facing kernel ABI: `alloc`, `dealloc` and `invoke` (spec §3).
//!
//! This is the real transport the desktop host uses. The spike exports in
//! `lib.rs` exist to exercise the link; the host talks to this module.
//!
//! Shapes never leave linear memory. `invoke` returns a `ShapeId` into
//! [`SHAPES`]; the host's `Shape` handle sends `Op::DropShape` when its last
//! clone is dropped.
//!
//! Each dispatch arm decodes a typed request and encodes a typed response
//! through [`abi::WireCodec`]; the wire layout lives in `ferrocad_occt_wasm_abi`,
//! never here.

use std::sync::Mutex;

use ferrocad_geom::{
    ElementKind, ElementRef, GeomError, GeometryBackend, Shape, TessellationOptions,
};
use ferrocad_occt::OcctBackend;
use ferrocad_occt_wasm_abi as abi;
use ferrocad_types::{Matrix4, Vector3};

use abi::{WireDecode, WireEncode};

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
        abi::Op::Ping => run(|| Ok(abi::Version(abi::ABI_VERSION).encode())),
        abi::Op::MakeBox => run(|| {
            let req = abi::MakeBoxRequest::decode(request).map_err(wire)?;
            let shape = backend
                .make_box(req.length, req.width, req.height)
                .map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::Tessellate => run(|| {
            let req = abi::TessellateRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let options = TessellationOptions {
                linear_deflection: req.linear,
                angular_deflection: req.angular,
                relative: req.relative,
            };
            let mesh = backend.tessellate(&shape, &options).map_err(geom)?;
            Ok(abi::Mesh(mesh).encode())
        }),
        abi::Op::DropShape => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            drop_shape(req.id);
            Ok(abi::Empty.encode())
        }),
        abi::Op::Fuse | abi::Op::Cut => run(|| {
            let req = abi::BinaryRequest::decode(request).map_err(wire)?;
            let a = get(req.a).map_err(wire)?;
            let b = get(req.b).map_err(wire)?;
            let result = if op == abi::Op::Fuse {
                backend.fuse(&a, &b, req.tolerance)
            } else {
                backend.cut(&a, &b, req.tolerance)
            }
            .map_err(geom)?;
            Ok(shape_id(result.shape))
        }),
        abi::Op::SaveShape => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(abi::RawBytes(backend.save_shape(&shape)).encode())
        }),
        abi::Op::LoadShape => run(|| {
            let req = abi::RawBytes::decode(request).map_err(wire)?;
            let shape = backend
                .load_shape(&req.0)
                .ok_or_else(|| "invalid BRep bytes".to_string())?;
            Ok(shape_id(shape))
        }),
        abi::Op::Fillet => run(|| {
            let req = abi::FilletRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let available = backend.elements(&shape, ElementKind::Edge);
            let mut edges = Vec::with_capacity(req.edges.len());
            for name in &req.edges {
                let edge = available
                    .iter()
                    .find(|element| &element.name == name)
                    .map(|element| ElementRef {
                        shape: element.shape.clone(),
                        name: element.name.clone(),
                    })
                    .ok_or_else(|| format!("unknown edge {name}"))?;
                edges.push(edge);
            }
            let result = backend.fillet(&shape, &edges, req.radius).map_err(geom)?;
            Ok(shape_id(result.shape))
        }),
        abi::Op::Resolve => run(|| {
            let req = abi::ResolveRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let resolved = backend
                .resolve(&shape, &req.name)
                .map(|resolved| abi::ShapeId {
                    id: insert(resolved),
                });
            Ok(resolved.encode())
        }),
        abi::Op::Elements => run(|| {
            let req = abi::ElementsRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let kind =
                kind_from_code(req.kind).ok_or_else(|| "unknown element kind".to_string())?;
            let elements: Vec<abi::ElementWire> = backend
                .elements(&shape, kind)
                .into_iter()
                .map(|element| abi::ElementWire {
                    name: element.name,
                    shape: insert(element.shape),
                })
                .collect();
            Ok(elements.encode())
        }),
        abi::Op::StepBytes => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(abi::RawBytes(backend.step_bytes(&shape).map_err(geom)?).encode())
        }),
        abi::Op::FromStepBytes => run(|| {
            let req = abi::RawBytes::decode(request).map_err(wire)?;
            let shape = backend.from_step_bytes(&req.0).map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::Place | abi::Op::Relocate => run(|| {
            let req = abi::PlaceRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let placement = req.placement.to_placement();
            let moved = if op == abi::Op::Place {
                backend.place(&shape, &placement)
            } else {
                backend.relocate(&shape, &placement)
            }
            .map_err(geom)?;
            Ok(shape_id(moved))
        }),
        abi::Op::MassProperties => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let masses = backend
                .mass_properties(&shape)
                .map(|mass| abi::MassPropertiesWire {
                    length: mass.length,
                    area: mass.area,
                    volume: mass.volume,
                    center: [
                        mass.center_of_mass.x,
                        mass.center_of_mass.y,
                        mass.center_of_mass.z,
                    ],
                });
            Ok(masses.encode())
        }),
        abi::Op::Bounds => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let bounds = backend.bounds(&shape).map(|(min, max)| abi::BoundsWire {
                min: [min.x, min.y, min.z],
                max: [max.x, max.y, max.z],
            });
            Ok(bounds.encode())
        }),
        abi::Op::StaticMoments => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let moments = backend.static_moments(&shape).map(abi::MomentsWire);
            Ok(moments.encode())
        }),
        abi::Op::InertiaMatrix => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let inertia = backend
                .inertia_matrix(&shape)
                .map(|matrix| abi::InertiaWire { m: matrix.m });
            Ok(inertia.encode())
        }),
        abi::Op::OptimalBounds => run(|| {
            let req = abi::OptimalBoundsRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let bounds = backend
                .optimal_bounds(&shape, req.use_triangulation, req.use_tolerance)
                .map(|(min, max)| abi::BoundsWire {
                    min: [min.x, min.y, min.z],
                    max: [max.x, max.y, max.z],
                });
            Ok(bounds.encode())
        }),
        abi::Op::ElementKind => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let kind = backend
                .element_kind(&shape)
                .map(|kind| abi::ElementKindWire(kind_code(kind)));
            Ok(kind.encode())
        }),
        abi::Op::IsDegenerate => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let value = backend.is_degenerate(&shape).map_err(geom)?;
            Ok(value.encode())
        }),
        abi::Op::IsClosed => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let value = backend.is_closed(&shape).map_err(geom)?;
            Ok(value.encode())
        }),
        abi::Op::ShapeTolerance => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let value = backend.shape_tolerance(&shape).map_err(geom)?;
            Ok(value.encode())
        }),
        abi::Op::ShapeHash => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let value = backend.shape_hash(&shape).map_err(geom)?;
            Ok(value.encode())
        }),
        abi::Op::OuterWire => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let wire_shape = backend.outer_wire(&shape).map(|wire_shape| abi::ShapeId {
                id: insert(wire_shape),
            });
            Ok(wire_shape.encode())
        }),
        abi::Op::Children => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let children: Vec<abi::ShapeId> = backend
                .children(&shape)
                .into_iter()
                .map(|child| abi::ShapeId { id: insert(child) })
                .collect();
            Ok(children.encode())
        }),
        abi::Op::CountSubShapes => run(|| {
            let req = abi::SubShapeCountRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let count = backend.count_sub_shapes(&shape, &req.kind).map_err(geom)? as u64;
            Ok(count.encode())
        }),
        abi::Op::Clean => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let cleaned = backend.clean(&shape).map(|cleaned| abi::ShapeId {
                id: insert(cleaned),
            });
            Ok(cleaned.encode())
        }),
        abi::Op::Reversed => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let reversed = backend.reversed(&shape).map_err(geom)?;
            Ok(shape_id(reversed))
        }),
        abi::Op::MakeSphere => run(|| {
            let req = abi::SphereRequest::decode(request).map_err(wire)?;
            let shape = backend
                .make_sphere(req.radius, vector3(req.center))
                .map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::MakeCylinder => run(|| {
            let req = abi::CylinderRequest::decode(request).map_err(wire)?;
            let shape = backend
                .make_cylinder(
                    req.radius,
                    req.height,
                    vector3(req.base),
                    vector3(req.direction),
                )
                .map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::MakeCone => run(|| {
            let req = abi::ConeRequest::decode(request).map_err(wire)?;
            let shape = backend
                .make_cone(
                    req.radius1,
                    req.radius2,
                    req.height,
                    vector3(req.base),
                    vector3(req.direction),
                )
                .map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::MakeVertex => run(|| {
            let req = abi::VertexRequest::decode(request).map_err(wire)?;
            let shape = backend.make_vertex(vector3(req.point)).map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::MakeCompound => run(|| {
            let req = abi::CompoundRequest::decode(request).map_err(wire)?;
            let mut shapes = Vec::with_capacity(req.shapes.len());
            for id in req.shapes {
                shapes.push(get(id.id).map_err(wire)?);
            }
            let shape = backend.make_compound(&shapes).map_err(geom)?;
            Ok(shape_id(shape))
        }),
        abi::Op::Common => run(|| {
            let req = abi::BinaryRequest::decode(request).map_err(wire)?;
            let a = get(req.a).map_err(wire)?;
            let b = get(req.b).map_err(wire)?;
            let result = backend.common(&a, &b, req.tolerance).map_err(geom)?;
            Ok(shape_id(result.shape))
        }),
        abi::Op::IsEqual => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let a = get(req.a).map_err(wire)?;
            let b = get(req.b).map_err(wire)?;
            let value = backend.is_equal(&a, &b).map_err(geom)?;
            Ok(value.encode())
        }),
        abi::Op::IsValid => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(backend.is_valid(&shape).encode())
        }),
        abi::Op::SameShape => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let a = get(req.a).map_err(wire)?;
            let b = get(req.b).map_err(wire)?;
            Ok(backend.same_shape(&a, &b).encode())
        }),
        abi::Op::Transform => run(|| {
            let req = abi::TransformRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let matrix = Matrix4::from_values(req.matrix);
            let moved = backend.transform(&shape, &matrix).map_err(geom)?;
            Ok(shape_id(moved))
        }),
        abi::Op::Refine => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let refined = backend.refine(&shape).map(|result| abi::ShapeId {
                id: insert(result.shape),
            });
            Ok(refined.encode())
        }),
        abi::Op::VertexPoint => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let point = backend
                .vertex_point(&shape)
                .map(|point| abi::PointWire([point.x, point.y, point.z]));
            Ok(point.encode())
        }),
        abi::Op::PlanarNormal => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let normal = backend
                .planar_normal(&shape)
                .map(|normal| abi::PointWire([normal.x, normal.y, normal.z]));
            Ok(normal.encode())
        }),
        abi::Op::Extrude => run(|| {
            let req = abi::ExtrudeRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let extruded = backend
                .extrude(&shape, vector3(req.direction))
                .map_err(geom)?;
            Ok(shape_id(extruded))
        }),
        abi::Op::ShapeType => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let name = backend.shape_type(&shape).map(str::to_string);
            Ok(name.encode())
        }),
        abi::Op::Orientation => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let name = backend.orientation(&shape).map(str::to_string);
            Ok(name.encode())
        }),
        abi::Op::SurfaceType => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let name = backend.surface_type(&shape);
            Ok(name.encode())
        }),
        abi::Op::BrepString => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let text = backend.brep_string(&shape).map_err(geom)?;
            Ok(text.encode())
        }),
        abi::Op::PrincipalProperties => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let props = backend
                .principal_properties(&shape)
                .map(|props| abi::PrincipalPropertiesWire::from(&props));
            Ok(props.encode())
        }),
        abi::Op::SurfaceData => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let data = backend
                .surface_data(&shape)
                .map(|data| abi::SurfaceDataWire::from(&data));
            Ok(data.encode())
        }),
        abi::Op::CurveOf => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let curve = backend.curve_of(&shape).map_err(geom)?;
            Ok(abi::CurveWire::from(&curve).encode())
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

fn kind_code(kind: ElementKind) -> u8 {
    match kind {
        ElementKind::Solid => 0,
        ElementKind::Shell => 1,
        ElementKind::Face => 2,
        ElementKind::Wire => 3,
        ElementKind::Edge => 4,
        ElementKind::Vertex => 5,
    }
}

fn shape_id(shape: Shape) -> Vec<u8> {
    abi::ShapeId { id: insert(shape) }.encode()
}

fn vector3(v: [f64; 3]) -> Vector3 {
    Vector3::new(v[0], v[1], v[2])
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
