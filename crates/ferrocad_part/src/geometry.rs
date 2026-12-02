//! The geometry verbs: shapes over handles, as values.
//!
//! These are the `"part"` namespace of the script doorway (`ferrocad_doc_api`). A kernel
//! shape cannot travel as JSON, so the `make*` verbs park the result in
//! `ferrocad_doc_api::handles` and answer `{"$": "shape", "id": N}`; every other verb takes
//! that handle back (`volume`, `boundBox`, `tessellate`, `release`).
//!
//! The shared Python `Part` class is written against this, so both engines answer one
//! implementation instead of two. The envelope is the doorway's; a failure is a
//! response, not an exception.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use ferrocad_core::ExtensionValue;
use ferrocad_doc_api::handles;
use ferrocad_doc_api::namespace::{NamespaceHandler, Verb};
use ferrocad_geom::{
    ElementKind, ElementRef, GeomError, GeometryBackend, OpResult, Shape, TessellationOptions,
};
use ferrocad_types::{Placement, Rotation, Vector3};
use serde_json::{Value, json};

use crate::registered_backend;
use crate::shape_property::ShapeProperty;

/// The `"part"` namespace: these verbs, registered when Part is composed.
pub struct Geometry;


impl NamespaceHandler for Geometry {
    fn handle(&self, request: &Value) -> Result<Value, String> {
        dispatch(request)
    }

    fn verbs(&self) -> &'static [Verb] {
        // The schema is the single source: the names and write flags the router and
        // the sandbox ask about are the descriptors the generators read.
        static VERBS: std::sync::OnceLock<&'static [Verb]> = std::sync::OnceLock::new();
        VERBS.get_or_init(|| {
            let verbs: Vec<Verb> = crate::schema::part()
                .verbs
                .iter()
                .map(|spec| Verb {
                    name: spec.name,
                    writes: spec.writes,
                })
                .collect();
            let verbs: &'static [Verb] = Box::leak(verbs.into_boxed_slice());
            verbs
        })
    }
}

/// The JSON entry point, as `Part.call(request)`.
///
/// This is the `"part"` namespace of the document doorway, so it is one call path with
/// `ferrocad.call({"namespace": "part", …})`. The namespace is forced, so `Part.call`
/// cannot be used to reach a document verb on a host that guards those separately.
pub fn call(request: &str) -> String {
    let mut request: Value = match serde_json::from_str(request) {
        Ok(request) => request,
        Err(error) => {
            return ferrocad_doc_api::error_response(format!("request is not JSON: {error}"));
        }
    };
    match &mut request {
        Value::Object(map) => {
            map.insert("namespace".to_string(), json!("part"));
        }
        _ => return ferrocad_doc_api::error_response("request is not a JSON object"),
    }
    ferrocad_doc_api::DocApi::new().call(&request.to_string())
}

/// One request of this namespace; the doorway wraps the result.
/// The verb groups, asked in order until one serves the call.
const GROUPS: &[fn(&str, &Value) -> Option<Result<Value, String>>] = &[
    crate::primitives::handle,
    crate::constructors::handle,
    crate::curves::handle,
    crate::edge::handle,
    crate::solids::handle,
    crate::booleans::handle,
    crate::dress::handle,
    crate::transforms::handle,
    crate::reads::handle,
    crate::evaluate::handle,
    crate::shapes::handle,
    crate::faces::handle,
    crate::geomops::handle,
    crate::massprops::handle,
    crate::elements::handle,
    crate::handles::handle,
];

pub fn dispatch(request: &Value) -> Result<Value, String> {
    let call = request
        .get("call")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `call` name".to_string())?;
    for group in GROUPS {
        if let Some(result) = group(call, request) {
            return result;
        }
    }
    Err(format!("unknown call {call:?}; expected {}", expected_verbs()))
}

pub(crate) fn make_box(request: &Value) -> Result<Value, String> {
    let base = request
        .get("base")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let direction = request
        .get("direction")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    let backend = backend()?;
    let mut shape = backend
        .make_box(
            number(request, "length")?,
            number(request, "width")?,
            number(request, "height")?,
        )
        .map_err(|error| format!("makeBox failed: {error}"))?;
    // A box is built at the origin along `+Z`; `pnt`/`dir` (the same `base`/`direction`
    // every primitive takes) place it. A zero direction means "do not turn it".
    let turned = direction.x != 0.0 || direction.y != 0.0 || direction.z != 1.0;
    if base.x != 0.0 || base.y != 0.0 || base.z != 0.0 || turned {
        let rotation = if direction.x == 0.0 && direction.y == 0.0 && direction.z == 0.0 {
            Rotation::identity()
        } else {
            Rotation::from_vectors(Vector3::new(0.0, 0.0, 1.0), direction)
        };
        shape = backend
            .place(&shape, &Placement::new(base, rotation))
            .map_err(|error| format!("makeBox failed: {error}"))?;
    }
    Ok(handle_of_shape(shape))
}

pub(crate) fn make_cylinder(request: &Value) -> Result<Value, String> {
    let base = request
        .get("base")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let direction = request
        .get("direction")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    let shape = backend()?
        .make_cylinder(
            number(request, "radius")?,
            number(request, "height")?,
            base,
            direction,
        )
        .map_err(|error| format!("makeCylinder failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

pub(crate) fn make_sphere(request: &Value) -> Result<Value, String> {
    let center = request
        .get("center")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let shape = backend()?
        .make_sphere(number(request, "radius")?, center)
        .map_err(|error| format!("makeSphere failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

pub(crate) fn make_cone(request: &Value) -> Result<Value, String> {
    let base = request
        .get("base")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let direction = request
        .get("direction")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    let shape = backend()?
        .make_cone(
            number(request, "radius1")?,
            number(request, "radius2")?,
            number(request, "height")?,
            base,
            direction,
        )
        .map_err(|error| format!("makeCone failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

pub(crate) fn make_compound(request: &Value) -> Result<Value, String> {
    let parts = shape_list(request, "shapes")?;
    let shape = backend()?
        .make_compound(&parts)
        .map_err(|error| format!("makeCompound failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

pub(crate) fn make_wire(request: &Value) -> Result<Value, String> {
    let edges = shape_list(request, "edges")?;
    let shape = backend()?
        .make_wire(&edges)
        .map_err(|error| format!("makeWire failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

pub(crate) fn make_face(request: &Value) -> Result<Value, String> {
    let wires = shape_list(request, "wires")?;
    let shape = backend()?
        .make_face(&wires)
        .map_err(|error| format!("makeFace failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// The three two-shape booleans, so one function serves all of them.
#[derive(Clone, Copy)]
pub(crate) enum Boolean {
    Cut,
    Fuse,
    Common,
}

impl Boolean {
    fn name(self) -> &'static str {
        match self {
            Boolean::Cut => "cut",
            Boolean::Fuse => "fuse",
            Boolean::Common => "common",
        }
    }

    fn apply(
        self,
        backend: &dyn GeometryBackend,
        a: &Shape,
        b: &Shape,
        tolerance: f64,
    ) -> Result<OpResult, GeomError> {
        match self {
            Boolean::Cut => backend.cut(a, b, tolerance),
            Boolean::Fuse => backend.fuse(a, b, tolerance),
            Boolean::Common => backend.common(a, b, tolerance),
        }
    }
}

pub(crate) fn boolean(request: &Value, kind: Boolean) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let tool = shape_by_id(handle_id(request, "tool")?)?;
    // `Shape.cut`/`fuse`/`common` default to an exact (zero) tolerance; a caller that
    // needs the automatic fuzzy value passes one.
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let backend = backend()?;
    let result = kind
        .apply(backend.as_ref(), &shape, &tool, tolerance)
        .map_err(|error| format!("{} failed: {error}", kind.name()))?;
    // Park the operation's element map beside the shape, keyed by the shape's own
    // identity, so a later `getElement`/`getElementHistory` can use it. The doorway
    // stores a bare shape; `ferrocad_geom::lineage_store` is the one place that
    // decides where its lineage lives, so the naming design can change there alone.
    // A backend without a stable hash simply records nothing.
    if let Ok(key) = backend.shape_hash(&result.shape) {
        ferrocad_geom::lineage_store::attach(
            key,
            ferrocad_geom::Lineage::from_history(
                &result.history,
                ferrocad_geom::MapVersion::default(),
            ),
        );
    }
    Ok(handle_of_shape(result.shape))
}

pub(crate) fn translate(request: &Value) -> Result<Value, String> {
    let id = handle_id(request, "shape")?;
    let shape = shape_by_id(id)?;
    let offset = request
        .get("vector")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `vector`".to_string())?;
    let delta = Placement::new(offset, Rotation::identity());
    let moved = backend()?
        .relocate(&shape, &delta)
        .map_err(|error| format!("translate failed: {error}"))?;
    // The move is baked into the geometry, so the answer reports the identity placement:
    // its location *is* where it is, and it carries no transform history for a later read
    // to compose onto. This is the browser class's semantics (`translate` answers a moved
    // shape whose placement reads identity), and the shared class relies on it.
    Ok(handle_of_shape(moved))
}

pub(crate) fn rotate(request: &Value) -> Result<Value, String> {
    let id = handle_id(request, "shape")?;
    let shape = shape_by_id(id)?;
    let axis = request
        .get("axis")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `axis`".to_string())?;
    if axis.is_null() {
        return Err("rotate needs a non-zero axis".to_string());
    }
    let center = request
        .get("center")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let degrees = number(request, "angle")?;
    // The rigid placement of a rotation by `degrees` about the axis through `center`.
    let rotation = Rotation::from_axis_angle(&axis, degrees.to_radians());
    let delta = Placement::new(
        center.sub(&rotation.to_matrix().transform(&center)),
        rotation,
    );
    let moved = backend()?
        .relocate(&shape, &delta)
        .map_err(|error| format!("rotate failed: {error}"))?;
    // As with `translate`, the turn is baked into the geometry and the answer reports the
    // identity placement rather than the rotation that produced it.
    Ok(handle_of_shape(moved))
}

pub(crate) fn volume(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        backend
            .mass_properties(shape)
            .map(|mass| json!({ "volume": mass.volume, "area": mass.area }))
            .ok_or_else(|| "the shape has no mass properties".to_string())
    })
}

pub(crate) fn mass_properties(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let mass = backend
            .mass_properties(shape)
            .ok_or_else(|| "the shape has no mass properties".to_string())?;
        Ok(json!({
            "length": mass.length,
            "area": mass.area,
            "volume": mass.volume,
            "centerOfMass": [
                mass.center_of_mass.x,
                mass.center_of_mass.y,
                mass.center_of_mass.z,
            ],
        }))
    })
}

pub(crate) fn area(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let mass = backend
            .mass_properties(shape)
            .ok_or_else(|| "the shape has no area".to_string())?;
        Ok(json!({ "area": mass.area }))
    })
}

pub(crate) fn center_of_mass(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let mass = backend
            .mass_properties(shape)
            .ok_or_else(|| "the shape has no centre of mass".to_string())?;
        Ok(json!({
            "centerOfMass": [
                mass.center_of_mass.x,
                mass.center_of_mass.y,
                mass.center_of_mass.z,
            ],
        }))
    })
}

pub(crate) fn shape_type(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        // The kernel reports the topological kind; a null shape is a compound.
        Ok(json!({ "shapeType": backend.shape_type(shape).unwrap_or("Compound") }))
    })
}

pub(crate) fn is_valid(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| Ok(json!({ "valid": backend.is_valid(shape) })))
}

pub(crate) fn is_null(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(json!({ "null": backend.shape_type(shape).is_none() }))
    })
}

/// Park every sub-shape of one kind and answer their handles.
pub(crate) fn element_list(request: &Value, kind: ElementKind) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let handles: Vec<Value> = backend
            .elements(shape, kind)
            .into_iter()
            .map(|element| handle_of(element.shape))
            .collect();
        Ok(json!({ "shapes": handles }))
    })
}

pub(crate) fn bound_box(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(match backend.bounds(shape) {
            Some((min, max)) => json!({
                "boundBox": {
                    "min": [min.x, min.y, min.z],
                    "max": [max.x, max.y, max.z],
                    "valid": true,
                }
            }),
            None => json!({
                "boundBox": { "min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0], "valid": false }
            }),
        })
    })
}

pub(crate) fn tessellate(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let mut options = TessellationOptions {
            linear_deflection: request.get("tolerance").and_then(Value::as_f64),
            ..TessellationOptions::default()
        };
        // An explicit angular deflection refines the mesh; absent, the seam's default
        // applies, so an older `tessellate(tolerance)` answers exactly as before.
        if let Some(angular) = request.get("angular").and_then(Value::as_f64) {
            options.angular_deflection = angular;
        }
        let mesh = backend
            .tessellate(shape, &options)
            .map_err(|error| format!("tessellate failed: {error}"))?;
        // The payload is the display mesh: positions are duplicated per face (an edge
        // two faces share is two points) and `facets` indexes them, which is what a
        // renderer wants and what upstream's `Shape.tessellate` returns as points and
        // facets. The three counts stay first so a caller that only measured keeps
        // working without reading the arrays.
        let facets: Vec<Value> = mesh
            .triangles
            .chunks_exact(3)
            .map(|triangle| json!([triangle[0], triangle[1], triangle[2]]))
            .collect();
        Ok(json!({
            "triangles": mesh.triangle_count(),
            "edges": mesh.segment_count(),
            "points": mesh.positions.len(),
            "positions": mesh.positions,
            "normals": mesh.normals,
            "facets": facets,
        }))
    })
}

pub(crate) fn release(request: &Value) -> Result<Value, String> {
    let id = handle_id(request, "shape")?;
    Ok(json!({ "released": release_by_id(id) }))
}

/// Drop a handle: its placement record and the registry entry.
///
/// The script-facing `release` verb and a host's `Part._release(id)` (called from
/// `Shape.__del__`) both come through here, so a released id can never leave a stale
/// placement behind.
pub(crate) fn release_by_id(id: u64) -> bool {
    placements()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&id);
    handles::remove(id)
}

/// The placement recorded for a handle, as the tagged value `setPlacement` accepts.
pub(crate) fn placement(request: &Value) -> Result<Value, String> {
    let id = handle_id(request, "shape")?;
    shape_by_id(id)?;
    let placement = placement_of(id);
    let q = placement.rotation.q;
    Ok(json!({
        "placement": {
            "$": "placement",
            "base": [placement.base.x, placement.base.y, placement.base.z],
            "rotation": [q[0], q[1], q[2], q[3]],
        }
    }))
}

/// The verbs a caller may name, from the schema, as the refusal lists them.
fn expected_verbs() -> String {
    let names: Vec<&str> = crate::schema::part()
        .verbs
        .iter()
        .map(|spec| spec.name)
        .collect();
    match names.split_last() {
        Some((last, rest)) if rest.is_empty() => (*last).to_string(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The kernel, or the refusal a host without one answers.
pub(crate) fn backend() -> Result<std::sync::Arc<dyn GeometryBackend>, String> {
    registered_backend().ok_or_else(|| "no geometry kernel is registered in this host".to_string())
}

/// Park `shape` and answer its handle.
/// The placement each parked handle was built or moved with.
///
/// The kernel keeps a move as a `TopLoc_Location`, but the FFI exposes no accessor to
/// read it back, so the doorway records the placement beside the handle. Every verb
/// that produces or moves a handle writes here; a shape built from other shapes (a
/// boolean, a compound) starts at the identity because its geometry is already final.
fn placements() -> &'static Mutex<HashMap<u64, Placement>> {
    static PLACEMENTS: OnceLock<Mutex<HashMap<u64, Placement>>> = OnceLock::new();
    PLACEMENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The placement recorded for a handle, or the identity if none was recorded.
pub(crate) fn placement_of(id: u64) -> Placement {
    placements()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&id)
        .copied()
        .unwrap_or_else(Placement::identity)
}

/// Park `shape` with the `placement` it was produced by.
///
/// The handle carries the kernel's topological kind (`"shapeType"`) so a language
/// facade picks `Part.Face`/`Part.Wire`/… from the handle alone: wrapping a sub-shape
/// then costs no second verb call.
pub(crate) fn handle_of_placed(shape: Shape, placement: Placement) -> Value {
    let kind = crate::registered_backend().and_then(|backend| backend.shape_type(&shape));
    let id = handles::insert(ExtensionValue::new(Box::new(ShapeProperty::new(shape))));
    placements()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(id, placement);
    match kind {
        Some(kind) => json!({ "$": "shape", "id": id, "shapeType": kind }),
        None => json!({ "$": "shape", "id": id }),
    }
}

pub(crate) fn handle_of(shape: Shape) -> Value {
    handle_of_placed(shape, Placement::identity())
}

/// The `{"shape": …}` wrapper a constructor answers, with the placement recorded.
pub(crate) fn handle_of_shape_placed(shape: Shape, placement: Placement) -> Value {
    json!({ "shape": handle_of_placed(shape, placement) })
}

pub(crate) fn handle_of_shape(shape: Shape) -> Value {
    json!({ "shape": handle_of(shape) })
}

/// Run `f` on the shape a request's handle names.
pub(crate) fn with_shape<T>(
    request: &Value,
    f: impl FnOnce(&dyn GeometryBackend, &Shape) -> Result<T, String>,
) -> Result<T, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let backend = backend()?;
    f(backend.as_ref(), &shape)
}

/// The target's own edge elements matching `edges`.
///
/// A dress-up must see the target's topology, not a foreign copy: an edge handed in
/// from another shape is matched to the target's own `EdgeN` when the geometry is
/// the same, and falls back to its position only when it is not. Shared by the
/// doorway verb and `ferrocad_part_py`'s native `makeFillet`/`makeChamfer`, so the
/// two cannot drift.
pub fn edge_references(
    backend: &dyn GeometryBackend,
    target: &Shape,
    edges: &[Shape],
) -> Vec<ElementRef> {
    let available = backend.elements(target, ElementKind::Edge);
    edges
        .iter()
        .enumerate()
        .map(|(position, edge)| {
            available
                .iter()
                .find(|element| backend.same_shape(&element.shape, edge))
                .cloned()
                .unwrap_or_else(|| ElementRef {
                    shape: edge.clone(),
                    name: format!("Edge{}", position + 1),
                })
        })
        .collect()
}

/// Round `edges` of `shape` at a constant `radius`.
///
/// The one implementation the doorway's `makeFillet` and the desktop binding's
/// native `Shape.makeFillet` call.
pub fn fillet(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    edges: &[Shape],
    radius: f64,
) -> Result<OpResult, GeomError> {
    let references = edge_references(backend, shape, edges);
    backend.fillet(shape, &references, radius)
}

/// Round `edges` with a radius running from `start` to `end` along each edge.
pub fn fillet_variable(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    edges: &[Shape],
    start: f64,
    end: f64,
) -> Result<Shape, GeomError> {
    let start_radii = vec![start; edges.len()];
    let end_radii = vec![end; edges.len()];
    backend.fillet_variable(shape, edges, &start_radii, &end_radii)
}

/// Bevel `edges` with `distance` and an optional second distance.
pub fn chamfer(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    edges: &[Shape],
    distance: f64,
    second: Option<f64>,
) -> Result<OpResult, GeomError> {
    let references = edge_references(backend, shape, edges);
    backend.chamfer(shape, &references, distance, second)
}

/// The shape a handle id parks, cloned out of the table.
pub(crate) fn shape_by_id(id: u64) -> Result<Shape, String> {
    handles::with(id, |value| {
        value
            .data()
            .as_any()
            .downcast_ref::<ShapeProperty>()
            .and_then(ShapeProperty::shape)
            .ok_or_else(|| format!("handle {id} is not a shape"))
    })
    .unwrap_or_else(|| Err(format!("no shape {id}")))
}

/// Resolve a request's array of shape handles (`makeCompound`).
pub(crate) fn shape_list(request: &Value, key: &str) -> Result<Vec<Shape>, String> {
    let items = request
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("request has no `{key}` array"))?;
    items
        .iter()
        .map(|item| {
            if item.get("$").and_then(Value::as_str) != Some("shape") {
                return Err(format!("`{key}` must hold shape handles"));
            }
            let id = item
                .get("id")
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("`{key}` has a handle with no id"))?;
            shape_by_id(id)
        })
        .collect()
}

/// The `{"$": "shape", "id": N}` handle a request carries.
pub(crate) fn handle_id(request: &Value, key: &str) -> Result<u64, String> {
    let tag = request
        .get(key)
        .ok_or_else(|| format!("request has no `{key}`"))?;
    if tag.get("$").and_then(Value::as_str) != Some("shape") {
        return Err(format!("`{key}` is not a shape handle"));
    }
    tag.get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("`{key}` has no id"))
}

/// A required number argument.
pub(crate) fn number(request: &Value, key: &str) -> Result<f64, String> {
    request
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("request has no `{key}` number"))
}

/// A `[x, y, z]` argument.
pub(crate) fn vector(value: &Value) -> Result<Vector3, String> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 3)
        .ok_or_else(|| "a vector is three numbers".to_string())?;
    let component = |index: usize| items[index].as_f64().unwrap_or(0.0);
    Ok(Vector3::new(component(0), component(1), component(2)))
}
