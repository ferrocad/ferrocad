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

use ferrocad_curves::{EdgeCurve, NurbsCurve};
use ferrocad_geom::{
    BsplineEdit, ElementKind, ElementRef, GeomError, GeometryBackend, Shape, TessellationOptions,
};
use ferrocad_occt::{OcctBackend, OcctError};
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

pub(crate) fn insert(shape: Shape) -> u32 {
    let mut shapes = arena();
    shapes.push(Some(shape));
    (shapes.len() - 1) as u32
}

pub(crate) fn get(id: u32) -> Result<Shape, abi::WireError> {
    arena()
        .get(id as usize)
        .and_then(|slot| slot.as_ref())
        .cloned()
        .ok_or(abi::WireError("unknown shape id"))
}

fn shapes(ids: &[u32]) -> Result<Vec<Shape>, abi::WireError> {
    ids.iter().map(|id| get(*id)).collect()
}

pub(crate) fn drop_shape(id: u32) {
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

pub(crate) fn dispatch(op_id: u32, request: &[u8]) -> Vec<u8> {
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
        abi::Op::CenterOfMass => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            let centre = backend
                .center_of_mass(&shape)
                .map(|point| abi::PointWire([point.x, point.y, point.z]));
            Ok(centre.encode())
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
        abi::Op::MakeEdge => run(|| {
            let curve_wire = abi::CurveWire::decode(request).map_err(wire)?;
            let curve = EdgeCurve::try_from(curve_wire).map_err(wire)?;
            Ok(shape_id(backend.make_edge(&curve).map_err(geom)?))
        }),
        abi::Op::MakeWire => run(|| {
            let req = abi::ShapeListRequest::decode(request).map_err(wire)?;
            let edges = shapes(&req.shapes).map_err(wire)?;
            Ok(shape_id(backend.make_wire(&edges).map_err(geom)?))
        }),
        abi::Op::MakeFace => run(|| {
            let req = abi::ShapeListRequest::decode(request).map_err(wire)?;
            let wires = shapes(&req.shapes).map_err(wire)?;
            Ok(shape_id(backend.make_face(&wires).map_err(geom)?))
        }),
        abi::Op::MakeFaces => run(|| {
            let req = abi::ShapeListRequest::decode(request).map_err(wire)?;
            let wires = shapes(&req.shapes).map_err(wire)?;
            Ok(shape_id(backend.make_faces(&wires).map_err(geom)?))
        }),
        abi::Op::AddWireToFace => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let face = get(req.a).map_err(wire)?;
            let wire = get(req.b).map_err(wire)?;
            Ok(shape_id(
                backend.add_wire_to_face(&face, &wire).map_err(geom)?,
            ))
        }),
        abi::Op::MakeSolid => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shell = get(req.id).map_err(wire)?;
            Ok(shape_id(backend.make_solid(&shell).map_err(geom)?))
        }),
        abi::Op::MakeShell => run(|| {
            let req = abi::ShapeListRequest::decode(request).map_err(wire)?;
            let faces = shapes(&req.shapes).map_err(wire)?;
            Ok(shape_id(backend.make_shell(&faces).map_err(geom)?))
        }),
        abi::Op::MakeShellFromWires => run(|| {
            let req = abi::ShapeListRequest::decode(request).map_err(wire)?;
            let wires = shapes(&req.shapes).map_err(wire)?;
            Ok(shape_id(
                backend.make_shell_from_wires(&wires).map_err(geom)?,
            ))
        }),
        abi::Op::MakeCompSolid => run(|| {
            let req = abi::ShapeListRequest::decode(request).map_err(wire)?;
            let solids = shapes(&req.shapes).map_err(wire)?;
            Ok(shape_id(backend.make_comp_solid(&solids).map_err(geom)?))
        }),
        abi::Op::Sew => run(|| {
            let req = abi::SewRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(shape_id(backend.sew(&shape, req.tolerance).map_err(geom)?))
        }),
        abi::Op::ConnectEdgesToWires => run(|| {
            let req = abi::ConnectEdgesRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(shape_id(
                backend
                    .connect_edges_to_wires(&shape, req.shared, req.tolerance)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::MakeWires => run(|| {
            let req = abi::MakeWiresRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(shape_id(
                backend
                    .make_wires(&shape, &req.op, req.tolerance)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::TransformGeometry => run(|| {
            let req = abi::TransformGeometryRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let matrix = Matrix4::from_values(req.matrix);
            Ok(shape_id(
                backend
                    .transform_geometry(&shape, &matrix, req.copy)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::GeneralTransform => run(|| {
            let req = abi::TransformRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let matrix = Matrix4::from_values(req.matrix);
            Ok(shape_id(
                backend.general_transform(&shape, &matrix).map_err(geom)?,
            ))
        }),
        abi::Op::FixShape => run(|| {
            let req = abi::FixShapeRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(shape_id(
                backend
                    .fix_shape(&shape, req.precision, req.min_tolerance, req.max_tolerance)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::Defeature => run(|| {
            let req = abi::ShapeAndListRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let faces = shapes(&req.others).map_err(wire)?;
            Ok(shape_id(backend.defeature(&shape, &faces).map_err(geom)?))
        }),
        abi::Op::MakeOffset => run(|| {
            let req = abi::OffsetRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(shape_id(
                backend
                    .make_offset(&shape, req.distance, req.join)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::Offset2d => run(|| {
            let req = abi::Offset2dRequest::decode(request).map_err(wire)?;
            let face = get(req.shape).map_err(wire)?;
            let result = backend
                .offset_2d(
                    &face,
                    req.offset,
                    req.join,
                    req.fill,
                    req.open_result,
                    req.intersection,
                )
                .map_err(geom)?;
            Ok(shape_id(result))
        }),
        abi::Op::MakeThickness => run(|| {
            let req = abi::ThicknessRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let faces = shapes(&req.closing_faces).map_err(wire)?;
            Ok(shape_id(
                backend
                    .make_thickness(&shape, &faces, req.thickness, req.tolerance)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::Section => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let a = get(req.a).map_err(wire)?;
            let b = get(req.b).map_err(wire)?;
            Ok(shape_id(backend.section(&a, &b).map_err(geom)?))
        }),
        abi::Op::Project => run(|| {
            let req = abi::ShapeAndListRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let tools = shapes(&req.others).map_err(wire)?;
            Ok(shape_id(backend.project(&shape, &tools).map_err(geom)?))
        }),
        abi::Op::ProjectShape => run(|| {
            let req = abi::ProjectShapeRequest::decode(request).map_err(wire)?;
            let target = get(req.target).map_err(wire)?;
            let tool = get(req.tool).map_err(wire)?;
            let direction = Vector3::new(req.direction[0], req.direction[1], req.direction[2]);
            Ok(shape_id(
                backend
                    .project_shape(&target, &tool, direction, req.parallel)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::Complement => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(shape_id(backend.complement(&shape).map_err(geom)?))
        }),
        abi::Op::RemoveInternalWires => run(|| {
            let req = abi::RemoveInternalRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let (shape, performed) = backend
                .remove_internal_wires(&shape, req.minimum_area)
                .map_err(geom)?;
            Ok(abi::ShapeBoolWire {
                shape: insert(shape),
                performed,
            }
            .encode())
        }),
        abi::Op::SplitEdge => run(|| {
            let req = abi::SplitEdgeRequest::decode(request).map_err(wire)?;
            let edge = get(req.edge).map_err(wire)?;
            Ok(shape_id(
                backend.split_edge(&edge, &req.parameters).map_err(geom)?,
            ))
        }),
        abi::Op::RemoveShape => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let shape = get(req.a).map_err(wire)?;
            let sub = get(req.b).map_err(wire)?;
            Ok(shape_id(backend.remove_shape(&shape, &sub).map_err(geom)?))
        }),
        abi::Op::ReplaceShape => run(|| {
            let req = abi::ReplaceRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let from = get(req.from).map_err(wire)?;
            let to = get(req.to).map_err(wire)?;
            Ok(shape_id(
                backend.replace_shape(&shape, &from, &to).map_err(geom)?,
            ))
        }),
        abi::Op::WithOrientation => run(|| {
            let req = abi::OrientationRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(shape_id(
                backend
                    .with_orientation(&shape, &req.orientation)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::Slice => run(|| {
            let req = abi::SliceRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let direction = Vector3::new(req.direction[0], req.direction[1], req.direction[2]);
            let pieces = backend
                .slice(&shape, direction, req.distance)
                .map_err(geom)?;
            let ids: Vec<abi::ShapeId> = pieces
                .into_iter()
                .map(|piece| abi::ShapeId { id: insert(piece) })
                .collect();
            Ok(ids.encode())
        }),
        abi::Op::MakeLoft => run(|| {
            let req = abi::LoftRequest::decode(request).map_err(wire)?;
            let wires = shapes(&req.wires).map_err(wire)?;
            Ok(shape_id(
                backend.make_loft(&wires, req.solid).map_err(geom)?,
            ))
        }),
        abi::Op::MakeRuledSurface => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let first = get(req.a).map_err(wire)?;
            let second = get(req.b).map_err(wire)?;
            Ok(shape_id(
                backend.make_ruled_surface(&first, &second).map_err(geom)?,
            ))
        }),
        abi::Op::MakePipe => run(|| {
            let req = abi::PipeRequest::decode(request).map_err(wire)?;
            let spine = get(req.spine).map_err(wire)?;
            let profile = get(req.profile).map_err(wire)?;
            Ok(shape_id(
                backend
                    .make_pipe(&spine, &profile, req.tolerance)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::MakeFilledFace => run(|| {
            let req = abi::ShapeListRequest::decode(request).map_err(wire)?;
            let edges = shapes(&req.shapes).map_err(wire)?;
            Ok(shape_id(backend.make_filled_face(&edges).map_err(geom)?))
        }),
        abi::Op::MakeEvolved => run(|| {
            let req = abi::EvolvedRequest::decode(request).map_err(wire)?;
            let spine = get(req.spine).map_err(wire)?;
            let profile = get(req.profile).map_err(wire)?;
            Ok(shape_id(
                backend
                    .make_evolved(
                        &spine,
                        &profile,
                        req.join,
                        req.axe_profile,
                        req.solid,
                        req.profile_on_spine,
                        req.tolerance,
                    )
                    .map_err(geom)?,
            ))
        }),
        abi::Op::FromBrepString => run(|| {
            let brep = String::decode(request).map_err(wire)?;
            Ok(shape_id(backend.from_brep_string(&brep).map_err(geom)?))
        }),
        abi::Op::DumpString => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(backend.dump_string(&shape).map_err(geom)?.encode())
        }),
        abi::Op::BrepBinary => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(abi::RawBytes(backend.brep_binary(&shape).map_err(geom)?).encode())
        }),
        abi::Op::FromBrepBinary => run(|| {
            let req = abi::RawBytes::decode(request).map_err(wire)?;
            Ok(shape_id(backend.from_brep_binary(&req.0).map_err(geom)?))
        }),
        abi::Op::IgesBytes => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(abi::RawBytes(backend.iges_bytes(&shape).map_err(geom)?).encode())
        }),
        abi::Op::FromIgesBytes => run(|| {
            let req = abi::RawBytes::decode(request).map_err(wire)?;
            Ok(shape_id(backend.from_iges_bytes(&req.0).map_err(geom)?))
        }),
        abi::Op::StlBytes => run(|| {
            let req = abi::ShapeDeflectionRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(abi::RawBytes(backend.stl_bytes(&shape, req.deflection).map_err(geom)?).encode())
        }),
        abi::Op::DistToShape => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let first = get(req.a).map_err(wire)?;
            let second = get(req.b).map_err(wire)?;
            let distance = backend.dist_to_shape(&first, &second).map_err(geom)?;
            Ok(abi::ShapeDistanceWire {
                distance: distance.distance,
                first: [distance.first.x, distance.first.y, distance.first.z],
                second: [distance.second.x, distance.second.y, distance.second.z],
            }
            .encode())
        }),
        abi::Op::GlobalTolerance => run(|| {
            let req = abi::GlobalToleranceRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(backend
                .global_tolerance(&shape, req.mode)
                .map_err(geom)?
                .encode())
        }),
        abi::Op::LimitTolerance => run(|| {
            let req = abi::ToleranceWindowRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let kind = req.kind.into();
            Ok(backend
                .limit_tolerance(&shape, req.minimum, req.maximum, kind)
                .map_err(geom)?
                .encode())
        }),
        abi::Op::ToleranceIn => run(|| {
            let req = abi::ToleranceWindowRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let kind = req.kind.into();
            let pieces = backend
                .tolerance_in(&shape, req.minimum, req.maximum, kind)
                .map_err(geom)?;
            let ids: Vec<abi::ShapeId> = pieces
                .into_iter()
                .map(|piece| abi::ShapeId { id: insert(piece) })
                .collect();
            Ok(ids.encode())
        }),
        abi::Op::ToleranceOver => run(|| {
            let req = abi::ToleranceOverRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let kind = req.kind.into();
            let pieces = backend
                .tolerance_over(&shape, req.value, kind)
                .map_err(geom)?;
            let ids: Vec<abi::ShapeId> = pieces
                .into_iter()
                .map(|piece| abi::ShapeId { id: insert(piece) })
                .collect();
            Ok(ids.encode())
        }),
        abi::Op::FixTolerance => run(|| {
            let req = abi::FixToleranceRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let kind = req.kind.into();
            backend
                .fix_tolerance(&shape, req.value, kind)
                .map_err(geom)?;
            Ok(abi::Empty.encode())
        }),
        abi::Op::ShellFreeEdges => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shell = get(req.id).map_err(wire)?;
            Ok(shape_id(backend.shell_free_edges(&shell).map_err(geom)?))
        }),
        abi::Op::IsInside => run(|| {
            let req = abi::IsInsideRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let point = Vector3::new(req.point[0], req.point[1], req.point[2]);
            Ok(backend
                .is_inside(&shape, point, req.tolerance, req.check_face)
                .map_err(geom)?
                .encode())
        }),
        abi::Op::IsPartner => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let a = get(req.a).map_err(wire)?;
            let b = get(req.b).map_err(wire)?;
            Ok(backend.is_partner(&a, &b).map_err(geom)?.encode())
        }),
        abi::Op::MakeBsplineEdge => run(|| {
            let req = abi::PointsRequest::decode(request).map_err(wire)?;
            let points: Vec<Vector3> = req
                .points
                .iter()
                .map(|point| Vector3::new(point[0], point[1], point[2]))
                .collect();
            Ok(shape_id(
                backend
                    .make_bspline_edge(&points, req.periodic)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::MakeBsplinePoles => run(|| {
            let req = abi::PolesRequest::decode(request).map_err(wire)?;
            let poles: Vec<Vector3> = req
                .poles
                .iter()
                .map(|pole| Vector3::new(pole[0], pole[1], pole[2]))
                .collect();
            Ok(shape_id(
                backend
                    .make_bspline_poles(&poles, req.degree, req.periodic)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::ToNurbs => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(shape_id(backend.to_nurbs(&shape).map_err(geom)?))
        }),
        abi::Op::BsplineSurfaceInterpolate => run(|| {
            let req = abi::GridRequest::decode(request).map_err(wire)?;
            let rows: Vec<Vec<Vector3>> = req
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|point| Vector3::new(point[0], point[1], point[2]))
                        .collect()
                })
                .collect();
            let data = backend.bspline_surface_interpolate(&rows).map_err(geom)?;
            Ok(abi::BsplineSurfaceWire::from(&data).encode())
        }),
        abi::Op::BsplineSurfaceFace => run(|| {
            let req = abi::GridRequest::decode(request).map_err(wire)?;
            let rows: Vec<Vec<Vector3>> = req
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|point| Vector3::new(point[0], point[1], point[2]))
                        .collect()
                })
                .collect();
            Ok(shape_id(backend.bspline_surface_face(&rows).map_err(geom)?))
        }),
        abi::Op::FaceCurveOnSurface => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let face = get(req.a).map_err(wire)?;
            let edge = get(req.b).map_err(wire)?;
            let data = backend.face_curve_on_surface(&face, &edge).map_err(geom)?;
            let wire = data.map(|data| abi::Bspline2dWire::from(&data));
            Ok(wire.encode())
        }),
        abi::Op::FaceValidate => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let face = get(req.id).map_err(wire)?;
            Ok(shape_id(backend.face_validate(&face).map_err(geom)?))
        }),
        abi::Op::BsplineEdit => run(|| {
            let req = abi::BsplineEditRequest::decode(request).map_err(wire)?;
            let curve = NurbsCurve::try_from(req.curve).map_err(wire)?;
            let edit: BsplineEdit = req.edit.into();
            let edited = backend.bspline_edit(&curve, &edit).map_err(geom)?;
            Ok(abi::NurbsCurveWire::from(&edited).encode())
        }),
        abi::Op::Revolve => run(|| {
            let req = abi::RevolveRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let center = Vector3::new(req.center[0], req.center[1], req.center[2]);
            let axis = Vector3::new(req.axis[0], req.axis[1], req.axis[2]);
            Ok(shape_id(
                backend
                    .revolve(&shape, center, axis, req.angle)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::Chamfer => run(|| {
            let req = abi::ChamferRequest::decode(request).map_err(wire)?;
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
            let result = backend
                .chamfer(&shape, &edges, req.d1, req.d2)
                .map_err(geom)?;
            Ok(shape_id(result.shape))
        }),
        abi::Op::RemoveShapes => run(|| {
            let req = abi::ShapeAndListRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let subs = shapes(&req.others).map_err(wire)?;
            Ok(shape_id(
                backend.remove_shapes(&shape, &subs).map_err(geom)?,
            ))
        }),
        abi::Op::ReplaceShapes => run(|| {
            let req = abi::ReplaceManyRequest::decode(request).map_err(wire)?;
            if req.from.len() != req.to.len() {
                return Err("replace_shapes needs matching from/to lists"
                    .to_string()
                    .into());
            }
            let shape = get(req.shape).map_err(wire)?;
            let mut replacements = Vec::with_capacity(req.from.len());
            for (from, to) in req.from.iter().zip(&req.to) {
                replacements.push((get(*from).map_err(wire)?, get(*to).map_err(wire)?));
            }
            Ok(shape_id(
                backend
                    .replace_shapes(&shape, &replacements)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::SubShapesOfType => run(|| {
            let req = abi::KindRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let subs = backend.sub_shapes_of_type(&shape, &req.kind);
            let ids: Vec<abi::ShapeId> = subs
                .into_iter()
                .map(|sub| abi::ShapeId { id: insert(sub) })
                .collect();
            Ok(ids.encode())
        }),
        abi::Op::ChildShapesOfType => run(|| {
            let req = abi::ChildKindRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let subs = backend
                .child_shapes_of_type(&shape, &req.kind, req.avoid.as_deref())
                .map_err(geom)?;
            let ids: Vec<abi::ShapeId> = subs
                .into_iter()
                .map(|sub| abi::ShapeId { id: insert(sub) })
                .collect();
            Ok(ids.encode())
        }),
        abi::Op::GeneralFuse => run(|| {
            let req = abi::GeneralFuseRequest::decode(request).map_err(wire)?;
            let shapes = shapes(&req.shapes).map_err(wire)?;
            let (shape, pieces) = backend.general_fuse(&shapes, req.tolerance).map_err(geom)?;
            let pieces: Vec<Vec<u32>> = pieces
                .into_iter()
                .map(|group| group.into_iter().map(insert).collect())
                .collect();
            Ok(abi::GeneralFuseWire {
                shape: insert(shape),
                pieces,
            }
            .encode())
        }),
        abi::Op::SplitShape => run(|| {
            let req = abi::SplitShapeRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let mut tools = Vec::with_capacity(req.tools.len());
            for pair in &req.tools {
                tools.push((get(pair[0]).map_err(wire)?, get(pair[1]).map_err(wire)?));
            }
            let (direct, left) = backend
                .split_shape(&shape, &tools, req.check_interior)
                .map_err(geom)?;
            let direct: Vec<u32> = direct.into_iter().map(insert).collect();
            let left: Vec<u32> = left.into_iter().map(insert).collect();
            Ok(abi::SplitShapeWire { direct, left }.encode())
        }),
        abi::Op::MakeShapeFromMesh => run(|| {
            let req = abi::MeshRequest::decode(request).map_err(wire)?;
            let points: Vec<Vector3> = req
                .points
                .iter()
                .map(|point| Vector3::new(point[0], point[1], point[2]))
                .collect();
            let facets: Vec<[usize; 3]> = req
                .facets
                .iter()
                .map(|facet| [facet[0] as usize, facet[1] as usize, facet[2] as usize])
                .collect();
            Ok(shape_id(
                backend
                    .make_shape_from_mesh(&points, &facets, req.tolerance, req.sew)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::Ancestors => run(|| {
            let req = abi::AncestorsRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let kind =
                kind_from_code(req.kind.0).ok_or_else(|| "unknown element kind".to_string())?;
            let Some(element_shape) = backend.resolve(&shape, &req.element) else {
                return Ok(Vec::<abi::ElementWire>::new().encode());
            };
            let element = ElementRef {
                shape: element_shape,
                name: req.element.clone(),
            };
            let ancestors = backend.ancestors(&shape, &element, kind);
            let wires: Vec<abi::ElementWire> = ancestors
                .into_iter()
                .map(|ancestor| abi::ElementWire {
                    name: ancestor.name,
                    shape: insert(ancestor.shape),
                })
                .collect();
            Ok(wires.encode())
        }),
        abi::Op::Continuity => run(|| {
            let req = abi::ContinuityRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let a = ElementRef {
                shape: get(req.a).map_err(wire)?,
                name: String::new(),
            };
            let b = ElementRef {
                shape: get(req.b).map_err(wire)?,
                name: String::new(),
            };
            let continuity: Option<abi::ContinuityWire> = backend
                .continuity(&shape, &a, &b)
                .map(abi::ContinuityWire::from);
            Ok(continuity.encode())
        }),
        abi::Op::ReflectLines => run(|| {
            let req = abi::ReflectLinesRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            Ok(shape_id(
                backend
                    .reflect_lines(
                        &shape,
                        vector3(req.view),
                        vector3(req.position),
                        vector3(req.up),
                        &req.edge_type,
                        req.visible,
                        req.on_shape,
                    )
                    .map_err(geom)?,
            ))
        }),
        abi::Op::MakeHelix => run(|| {
            let req = abi::HelixRequest::decode(request).map_err(wire)?;
            Ok(shape_id(
                backend
                    .make_helix(req.pitch, req.height, req.radius, req.angle, req.left)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::MakeThread => run(|| {
            let req = abi::ThreadRequest::decode(request).map_err(wire)?;
            Ok(shape_id(
                backend
                    .make_thread(req.pitch, req.depth, req.height, req.radius)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::FilletVariable => run(|| {
            let req = abi::FilletVariableRequest::decode(request).map_err(wire)?;
            let shape = get(req.shape).map_err(wire)?;
            let edges = shapes(&req.edges).map_err(wire)?;
            Ok(shape_id(
                backend
                    .fillet_variable(&shape, &edges, &req.start_radii, &req.end_radii)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::MakeFaceOnSurface => run(|| {
            let req = abi::FaceOnSurfaceRequest::decode(request).map_err(wire)?;
            let wires = shapes(&req.wires).map_err(wire)?;
            let surface = ferrocad_geom::SurfaceSpec::from(req.surface);
            Ok(shape_id(
                backend
                    .make_face_on_surface(&surface, &wires)
                    .map_err(geom)?,
            ))
        }),
        abi::Op::MakeFaceOnBand => run(|| {
            let req = abi::FaceOnBandRequest::decode(request).map_err(wire)?;
            let surface = ferrocad_geom::SurfaceSpec::from(req.surface);
            Ok(shape_id(
                backend
                    .make_face_on_band(&surface, req.u1, req.u2, req.v1, req.v2)
                    .map_err(geom)?,
            ))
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
        abi::Op::IsSeam => run(|| {
            let req = abi::EqualRequest::decode(request).map_err(wire)?;
            let edge = get(req.a).map_err(wire)?;
            let face = get(req.b).map_err(wire)?;
            Ok(backend.is_seam(&edge, &face).map_err(geom)?.encode())
        }),
        abi::Op::IsInfinite => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let shape = get(req.id).map_err(wire)?;
            Ok(backend.is_infinite(&shape).encode())
        }),
        abi::Op::EdgeParameterRange => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let edge = get(req.id).map_err(wire)?;
            let (first, last) = backend.edge_parameter_range(&edge).map_err(geom)?;
            Ok(abi::RangeWire { first, last }.encode())
        }),
        abi::Op::FaceParameterRange => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let face = get(req.id).map_err(wire)?;
            let (u0, u1, v0, v1) = backend.face_parameter_range(&face).map_err(geom)?;
            Ok(abi::UvBoundsWire { u0, u1, v0, v1 }.encode())
        }),
        abi::Op::LineDirection => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let edge = get(req.id).map_err(wire)?;
            let direction = backend
                .line_direction(&edge)
                .map(|direction| abi::PointWire([direction.x, direction.y, direction.z]));
            Ok(direction.encode())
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
        abi::Op::EdgeValueAt => run(|| {
            let req = abi::EdgeParameterRequest::decode(request).map_err(wire)?;
            let edge = get(req.edge).map_err(wire)?;
            let point = backend.edge_value_at(&edge, req.t).map_err(geom)?;
            Ok(abi::PointWire([point.x, point.y, point.z]).encode())
        }),
        abi::Op::EdgeDerivativeAt => run(|| {
            let req = abi::EdgeDerivativeRequest::decode(request).map_err(wire)?;
            let edge = get(req.edge).map_err(wire)?;
            let value = backend
                .edge_derivative_at(&edge, req.t, req.order)
                .map_err(geom)?;
            Ok(abi::PointWire([value.x, value.y, value.z]).encode())
        }),
        abi::Op::EdgeCurvatureAt => run(|| {
            let req = abi::EdgeParameterRequest::decode(request).map_err(wire)?;
            let edge = get(req.edge).map_err(wire)?;
            // Fully qualified: `OcctBackend` has an inherent `Option`-returning
            // helper of the same name that would shadow the trait method.
            let curvature =
                GeometryBackend::edge_curvature_at(&backend, &edge, req.t).map_err(geom)?;
            Ok(curvature.encode())
        }),
        abi::Op::EdgeCenterOfCurvatureAt => run(|| {
            let req = abi::EdgeParameterRequest::decode(request).map_err(wire)?;
            let edge = get(req.edge).map_err(wire)?;
            let point = backend
                .edge_center_of_curvature_at(&edge, req.t)
                .map_err(geom)?;
            Ok(abi::PointWire([point.x, point.y, point.z]).encode())
        }),
        abi::Op::EdgeParameterByLength => run(|| {
            let req = abi::EdgeByLengthRequest::decode(request).map_err(wire)?;
            let edge = get(req.edge).map_err(wire)?;
            let t = backend
                .edge_parameter_by_length(&edge, req.length, req.tolerance)
                .map_err(geom)?;
            Ok(t.encode())
        }),
        abi::Op::EdgeDiscretize => run(|| {
            let req = abi::EdgeDiscretizeRequest::decode(request).map_err(wire)?;
            let edge = get(req.edge).map_err(wire)?;
            let points = backend
                .edge_discretize(
                    &edge,
                    req.mode,
                    req.value,
                    req.curvature,
                    req.minimum,
                    req.first,
                    req.last,
                )
                .map_err(geom)?;
            let points: Vec<abi::PointWire> = points
                .into_iter()
                .map(|point| abi::PointWire([point.x, point.y, point.z]))
                .collect();
            Ok(points.encode())
        }),
        abi::Op::EdgeFirstVertex => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let edge = get(req.id).map_err(wire)?;
            Ok(shape_id(backend.edge_first_vertex(&edge).map_err(geom)?))
        }),
        abi::Op::EdgeLastVertex => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let edge = get(req.id).map_err(wire)?;
            Ok(shape_id(backend.edge_last_vertex(&edge).map_err(geom)?))
        }),
        abi::Op::FaceValueAt => run(|| {
            let req = abi::SurfaceParameterRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            let point = backend.face_value_at(&face, req.u, req.v).map_err(geom)?;
            Ok(abi::PointWire([point.x, point.y, point.z]).encode())
        }),
        abi::Op::FaceNormalAt => run(|| {
            let req = abi::SurfaceParameterRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            let normal =
                GeometryBackend::face_normal_at(&backend, &face, req.u, req.v).map_err(geom)?;
            Ok(abi::PointWire([normal.x, normal.y, normal.z]).encode())
        }),
        abi::Op::FaceCurvatureAt => run(|| {
            let req = abi::SurfaceParameterRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            let (first, second) =
                GeometryBackend::face_curvature_at(&backend, &face, req.u, req.v).map_err(geom)?;
            Ok(abi::CurvatureWire { first, second }.encode())
        }),
        abi::Op::FaceDerivativeAt => run(|| {
            let req = abi::FaceDerivativeRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            let (du, dv) = backend
                .face_derivative_at(&face, req.u, req.v, req.order)
                .map_err(geom)?;
            Ok(abi::DerivativesWire {
                du: [du.x, du.y, du.z],
                dv: [dv.x, dv.y, dv.z],
            }
            .encode())
        }),
        abi::Op::FaceUvNodes => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let face = get(req.id).map_err(wire)?;
            let nodes = backend.face_uv_nodes(&face).map_err(geom)?;
            let nodes: Vec<abi::UvWire> = nodes
                .into_iter()
                .map(|(u, v)| abi::UvWire { u, v })
                .collect();
            Ok(nodes.encode())
        }),
        abi::Op::SurfaceNormal => run(|| {
            let req = abi::SurfaceParameterRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            let normal = backend.surface_normal(&face, req.u, req.v).map_err(geom)?;
            Ok(abi::PointWire([normal.x, normal.y, normal.z]).encode())
        }),
        abi::Op::SurfaceParameter => run(|| {
            let req = abi::SurfacePointRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            let point = Vector3::new(req.point[0], req.point[1], req.point[2]);
            let (u, v) = backend.surface_parameter(&face, point).map_err(geom)?;
            Ok(abi::UvWire { u, v }.encode())
        }),
        abi::Op::SurfaceBounds => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let face = get(req.id).map_err(wire)?;
            let (u0, u1, v0, v1) = backend.surface_bounds(&face).map_err(geom)?;
            Ok(abi::UvBoundsWire { u0, u1, v0, v1 }.encode())
        }),
        abi::Op::SurfaceCurvature => run(|| {
            let req = abi::SurfaceParameterRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            let (first, second) = backend
                .surface_curvature(&face, req.u, req.v)
                .map_err(geom)?;
            Ok(abi::CurvatureWire { first, second }.encode())
        }),
        abi::Op::SurfacePeriodicity => run(|| {
            let req = abi::ShapeId::decode(request).map_err(wire)?;
            let face = get(req.id).map_err(wire)?;
            let (u_periodic, v_periodic, u_period, v_period) =
                backend.surface_periodicity(&face).map_err(geom)?;
            Ok(abi::PeriodicityWire {
                u_periodic,
                v_periodic,
                u_period,
                v_period,
            }
            .encode())
        }),
        abi::Op::FaceIsPartOfDomain => run(|| {
            let req = abi::SurfaceParameterRequest::decode(request).map_err(wire)?;
            let face = get(req.face).map_err(wire)?;
            Ok(backend
                .face_is_part_of_domain(&face, req.u, req.v)
                .map_err(geom)?
                .encode())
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

fn run(body: impl FnOnce() -> Result<Vec<u8>, GuestError>) -> Vec<u8> {
    match body() {
        Ok(body) => abi::ok(&body),
        Err(GuestError::Wire(message)) => abi::error(&message),
        Err(error) => error.encode(),
    }
}

/// A guest failure, before it becomes a wire response.
///
/// `Wire` stays on the plain [`abi::error`] status because it is a malformed
/// request, not a kernel verdict. The other variants carry the same kind and
/// operation the native `OcctBackend::classify` produces, so the host does not
/// have to parse the display text.
enum GuestError {
    Wire(String),
    Invalid { what: String, message: String },
    NotDone { operation: String, message: String },
    Exception { operation: String, message: String },
    Kernel { operation: String, message: String },
}

impl From<String> for GuestError {
    fn from(message: String) -> Self {
        Self::Wire(message)
    }
}

impl GuestError {
    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Wire(message) => abi::error(message),
            Self::Invalid { what, message } => abi::typed_error(abi::GUEST_INVALID, what, message),
            Self::NotDone { operation, message } => {
                abi::typed_error(abi::GUEST_NOT_DONE, operation, message)
            }
            Self::Exception { operation, message } => {
                abi::typed_error(abi::GUEST_EXCEPTION, operation, message)
            }
            Self::Kernel { operation, message } => {
                abi::typed_error(abi::GUEST_KERNEL, operation, message)
            }
        }
    }
}

fn wire(error: abi::WireError) -> GuestError {
    GuestError::Wire(error.to_string())
}

fn geom(error: GeomError) -> GuestError {
    match error.downcast_ref::<OcctError>() {
        Some(OcctError::InvalidInput { what }) => GuestError::Invalid {
            what: (*what).to_string(),
            message: error.to_string(),
        },
        Some(OcctError::NotDone { operation }) => GuestError::NotDone {
            operation: (*operation).to_string(),
            message: error.to_string(),
        },
        Some(OcctError::Exception { operation, message }) => GuestError::Exception {
            operation: (*operation).to_string(),
            message: message.clone(),
        },
        Some(OcctError::WrongBackend) => GuestError::Exception {
            operation: "shape ownership".to_string(),
            message: error.to_string(),
        },
        None => GuestError::Kernel {
            operation: String::new(),
            message: error.to_string(),
        },
    }
}
