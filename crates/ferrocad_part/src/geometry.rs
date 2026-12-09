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
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};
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

/// A box placed by `base` along `direction` (upstream `makeBox`'s `pnt`/`dir`).
///
/// The placement is skipped for the default (origin, `+Z`), so a plain box is exactly
/// the kernel's unplaced shape. Shared with the desktop binding's `Part.makeBox`, which
/// used to compose the same placement itself.
pub fn box_shape(
    length: f64,
    width: f64,
    height: f64,
    base: Vector3,
    direction: Vector3,
) -> Result<Shape, String> {
    let backend = backend()?;
    let shape = backend
        .make_box(length, width, height)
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
        return backend
            .place(&shape, &Placement::new(base, rotation))
            .map_err(|error| format!("makeBox failed: {error}"));
    }
    Ok(shape)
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
    let shape = box_shape(
        number(request, "length")?,
        number(request, "width")?,
        number(request, "height")?,
        base,
        direction,
    )?;
    Ok(handle_of_shape(shape))
}

/// A full cylinder about `base` along `direction` (shared with `Part.makeCylinder`'s
/// full-revolution path; a partial one is a desktop-only slice).
pub fn cylinder_shape(
    radius: f64,
    height: f64,
    base: Vector3,
    direction: Vector3,
) -> Result<Shape, String> {
    backend()?
        .make_cylinder(radius, height, base, direction)
        .map_err(|error| format!("makeCylinder failed: {error}"))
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
    let shape = cylinder_shape(
        number(request, "radius")?,
        number(request, "height")?,
        base,
        direction,
    )?;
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

/// Upstream's `Precision::Confusion` for the helix argument checks.
const HELIX_CONFUSION: f64 = 1e-7;

/// An exact helix edge (`Part.makeHelix`).
///
/// Upstream's checks and messages, in its order, then the old/new-style conical
/// height scaling. Shared with the desktop binding's `Part.makeHelix`, so both engines
/// ask the kernel for the same edge.
pub fn helix(
    pitch: f64,
    height: f64,
    radius: f64,
    angle: f64,
    left: bool,
    vertical: bool,
) -> Result<Shape, String> {
    if !pitch.is_finite() || pitch.abs() < HELIX_CONFUSION {
        return Err("Pitch of helix too small".to_string());
    }
    if !height.is_finite() || height.abs() < HELIX_CONFUSION {
        return Err("Height of helix too small".to_string());
    }
    if (height > 0.0 && pitch < 0.0) || (height < 0.0 && pitch > 0.0) {
        return Err("Pitch and height of helix not compatible".to_string());
    }
    let conical = angle >= HELIX_CONFUSION;
    if !conical {
        if radius < HELIX_CONFUSION {
            return Err("Radius of helix too small".to_string());
        }
    } else if angle.to_radians() < HELIX_CONFUSION {
        return Err("Angle of helix too small".to_string());
    }
    // Upstream's old-style conical segment ends at `v = height`, while the analytic cone
    // parameterisation ends at `v = height / cos(angle)`. Scaling the requested `pitch`
    // and `height` by `cos(angle)` leaves `u` unchanged and puts `v` at `height`.
    let (pitch_argument, height_argument) = if conical && !vertical {
        let cosine = angle.to_radians().cos();
        (pitch * cosine, height * cosine)
    } else {
        (pitch, height)
    };
    backend()?
        .make_helix(
            pitch_argument,
            height_argument,
            radius,
            if conical { angle } else { 0.0 },
            left,
        )
        .map_err(|error| format!("makeHelix failed: {error}"))
}

pub(crate) fn make_helix(request: &Value) -> Result<Value, String> {
    let shape = helix(
        number(request, "pitch")?,
        number(request, "height")?,
        number(request, "radius")?,
        request.get("angle").and_then(Value::as_f64).unwrap_or(-1.0),
        request.get("pleft").and_then(Value::as_bool).unwrap_or(false),
        request
            .get("pvertHeight")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    )?;
    Ok(handle_of_shape(shape))
}

/// The axial height one whole turn of a helix rises.
///
/// OCCT's cone parameter `v` is the distance along the generator
/// (`z = v cos(angle)`), and upstream's `makeLongHelix` advances `v` by one pitch per
/// turn, so a conical turn rises `pitch cos(angle)`.
fn helix_turn_height(pitch: f64, conical: bool, angle: f64) -> f64 {
    if conical {
        pitch * angle.to_radians().cos()
    } else {
        pitch
    }
}

/// The height (`z`) of the split point at `parameter` on an exact helix edge.
///
/// The seam exposes no point evaluation, but `split_edge` returns the pieces and their
/// shared vertex is the point at the parameter. An exact helix is strictly monotone in
/// `z`, so the interior vertex is the split point.
fn helix_split_height(edge: &Shape, parameter: f64, z_end: f64) -> Result<f64, String> {
    let kernel = backend()?;
    let wire = kernel
        .split_edge(edge, &[parameter])
        .map_err(|error| error.to_string())?;
    let margin = 1e-6 * z_end.abs().max(1.0);
    let mut heights = Vec::new();
    for element in kernel.elements(&wire, ElementKind::Edge) {
        for vertex in kernel.elements(&element.shape, ElementKind::Vertex) {
            if let Some(point) = kernel.vertex_point(&vertex.shape) {
                if point.z > margin && point.z < z_end - margin {
                    heights.push(point.z);
                }
            }
        }
    }
    heights.sort_by(|a, b| a.total_cmp(b));
    heights.dedup_by(|a, b| (*a - *b).abs() <= margin * 0.1);
    heights
        .first()
        .copied()
        .ok_or_else(|| "the helix turn boundary could not be measured".to_string())
}

/// The largest parameter `split_edge` accepts on `edge`, i.e. the last parameter of its
/// 3D representative.
///
/// The representative's parameter is **not** the surface `u` (OCCT's
/// `BRepLib::BuildCurves3d` rebuilds it as a B-spline with its own parameterisation), so
/// this is found by bracketing rather than assumed.
fn helix_split_limit(edge: &Shape) -> Result<f64, String> {
    let kernel = backend()?;
    let mut inside = 0.0;
    let mut outside = 1.0;
    while kernel.split_edge(edge, &[outside]).is_ok() {
        inside = outside;
        outside *= 2.0;
        if outside > 1.0e30 {
            return Err("the helix edge has no finite parameter limit".to_string());
        }
    }
    for _ in 0..60 {
        let middle = 0.5 * (inside + outside);
        if kernel.split_edge(edge, &[middle]).is_ok() {
            inside = middle;
        } else {
            outside = middle;
        }
    }
    Ok(inside)
}

/// The parameter at which the exact helix edge reaches axial height `target`.
///
/// `samples` holds `(parameter, height)` pairs sorted by height and is extended as the
/// search proceeds, so the next turn starts from a tight bracket. The search is a
/// safeguarded secant iteration on the monotone height.
fn helix_parameter_at_height(
    edge: &Shape,
    target: f64,
    z_end: f64,
    samples: &mut Vec<(f64, f64)>,
) -> Result<f64, String> {
    let lower = samples
        .iter()
        .rev()
        .find(|(_, height)| *height <= target)
        .copied()
        .ok_or_else(|| "no lower helix sample".to_string())?;
    let upper = samples
        .iter()
        .find(|(_, height)| *height >= target)
        .copied()
        .ok_or_else(|| "no upper helix sample".to_string())?;
    let mut low = lower;
    let mut high = upper;
    let tolerance = 1e-9 * z_end.abs().max(1.0);
    let mut best = low.0;
    for _ in 0..60 {
        let span = high.1 - low.1;
        if span.abs() <= tolerance {
            break;
        }
        let mut parameter = low.0 + (target - low.1) * (high.0 - low.0) / span;
        if high.0 - low.0 <= 1e-12 {
            break;
        }
        parameter = parameter.clamp(low.0 + 1e-12, high.0 - 1e-12);
        let height = helix_split_height(edge, parameter, z_end)?;
        samples.push((parameter, height));
        samples.sort_by(|a, b| a.1.total_cmp(&b.1));
        if (height - target).abs() <= tolerance {
            return Ok(parameter);
        }
        if height < target {
            low = (parameter, height);
        } else {
            high = (parameter, height);
        }
        best = parameter;
    }
    Ok(best)
}

/// The parameters at which the exact helix edge reaches each `target` height.
fn split_helix_turns(shape: &Shape, targets: &[f64], z_end: f64) -> Result<Vec<f64>, String> {
    let limit = helix_split_limit(shape)?;
    if !(limit > 0.0) {
        return Err("the helix edge has no split range".to_string());
    }
    let mut samples = vec![(0.0, 0.0), (limit, z_end)];
    let mut parameters = Vec::with_capacity(targets.len());
    for target in targets {
        parameters.push(helix_parameter_at_height(shape, *target, z_end, &mut samples)?);
    }
    Ok(parameters)
}

/// An exact helix wire split at whole turns (`Part.makeLongHelix`).
///
/// Upstream splits the helix into one edge per whole turn (a workaround for an OCC limit
/// on long helices) and returns the resulting wire. This builds the **exact** helix edge
/// once and splits it with the seam's `split_edge`, so the pieces are exact sub-arcs of
/// the analytic helix and their boundaries sit at the same whole turns as upstream's.
/// If a boundary cannot be located, the wire falls back to the single exact edge: the
/// geometry is still exact, only the split is missing.
pub fn long_helix(
    pitch: f64,
    height: f64,
    radius: f64,
    angle: f64,
    left: bool,
) -> Result<Shape, String> {
    // Upstream's `makeLongHelix` requires a positive pitch and height.
    if !pitch.is_finite() || pitch < HELIX_CONFUSION {
        return Err("Pitch of helix too small".to_string());
    }
    if !height.is_finite() || height < HELIX_CONFUSION {
        return Err("Height of helix too small".to_string());
    }
    let conical = angle >= HELIX_CONFUSION;
    if !conical && radius < HELIX_CONFUSION {
        return Err("Radius of helix too small".to_string());
    }

    let kernel = backend()?;
    let shape = kernel
        .make_helix(
            // Upstream advances the cone's generator parameter by one pitch per turn,
            // i.e. the old-style segment. The kernel builds the new-style cone, so both
            // arguments are scaled by `cos(angle)` to recover `v = pitch` per turn.
            if conical {
                pitch * angle.to_radians().cos()
            } else {
                pitch
            },
            if conical {
                height * angle.to_radians().cos()
            } else {
                height
            },
            radius,
            if conical { angle } else { 0.0 },
            left,
        )
        .map_err(|error| format!("makeLongHelix failed: {error}"))?;

    let turns = height / pitch;
    let whole_turns = turns.floor();
    let part_turn = turns - whole_turns;
    let z_end = if conical {
        height * angle.to_radians().cos()
    } else {
        height
    };
    let turn_height = helix_turn_height(pitch, conical, angle);

    // The interior whole-turn boundaries: turn 1 .. turn `whole_turns`, and the
    // beginning of the part turn. A boundary at the curve's end is not a split.
    let mut targets = Vec::new();
    let mut boundary = 1.0;
    while boundary < whole_turns - HELIX_CONFUSION {
        targets.push(boundary * turn_height);
        boundary += 1.0;
    }
    if part_turn > HELIX_CONFUSION && whole_turns >= 1.0 {
        targets.push(whole_turns * turn_height);
    }

    if targets.is_empty() || whole_turns > 1.0e4 {
        // Nothing to split, or more turns than `Part::Helix` allows: the wire holds the
        // single exact edge.
        return kernel
            .make_wire(&[shape])
            .map_err(|error| error.to_string());
    }
    match split_helix_turns(&shape, &targets, z_end) {
        Ok(parameters) => kernel
            .split_edge(&shape, &parameters)
            .map_err(|error| error.to_string()),
        Err(_) => kernel
            .make_wire(&[shape])
            .map_err(|error| error.to_string()),
    }
}

pub(crate) fn make_long_helix(request: &Value) -> Result<Value, String> {
    let shape = long_helix(
        number(request, "pitch")?,
        number(request, "height")?,
        number(request, "radius")?,
        request.get("angle").and_then(Value::as_f64).unwrap_or(-1.0),
        request.get("pleft").and_then(Value::as_bool).unwrap_or(false),
    )?;
    Ok(handle_of_shape(shape))
}

/// Upstream's confusion tolerance for the thread argument checks.
const THREAD_CONFUSION: f64 = 1e-7;

/// A thread solid (`Part.makeThread`).
///
/// Upstream's positive-value checks, then the kernel's two-profile loft. Shared with
/// the desktop binding's `Part.makeThread`.
pub fn thread(pitch: f64, depth: f64, height: f64, radius: f64) -> Result<Shape, String> {
    if pitch < THREAD_CONFUSION {
        return Err("Pitch of thread too small".to_string());
    }
    if depth < THREAD_CONFUSION {
        return Err("Depth of thread too small".to_string());
    }
    if height < THREAD_CONFUSION {
        return Err("Height of thread too small".to_string());
    }
    if radius < THREAD_CONFUSION {
        return Err("Radius of thread too small".to_string());
    }
    backend()?
        .make_thread(pitch, depth, height, radius)
        .map_err(|error| format!("makeThread failed: {error}"))
}

pub(crate) fn make_thread(request: &Value) -> Result<Value, String> {
    let shape = thread(
        number(request, "pitch")?,
        number(request, "depth")?,
        number(request, "height")?,
        number(request, "radius")?,
    )?;
    Ok(handle_of_shape(shape))
}

/// `shape` with `sub` removed (`Shape.removeShape`).
pub fn remove_shape(shape: &Shape, sub: &Shape) -> Result<Shape, String> {
    backend()?
        .remove_shape(shape, sub)
        .map_err(|error| format!("removeShape failed: {error}"))
}

/// `shape` with `from` replaced by `to` (`Shape.replaceShape`).
pub fn replace_shape(shape: &Shape, from: &Shape, to: &Shape) -> Result<Shape, String> {
    backend()?
        .replace_shape(shape, from, to)
        .map_err(|error| format!("replaceShape failed: {error}"))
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
pub enum Boolean {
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

    /// Run the operation on the backend. Shared with the desktop binding's
    /// `Shape.cut`/`fuse`/`common`, so the two cannot map a verb to a different kernel
    /// call.
    pub fn apply(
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
    // The geometry is moved and the accumulated placement travels with it, as upstream's
    // `TopoShape::translate` (and the desktop class) do: `Shape.Placement` reads the
    // transform rather than the identity. The geometry stays baked, so a later query needs
    // no extra transform.
    let placement = delta.compose(&placement_of(id));
    Ok(handle_of_shape_placed(moved, placement))
}

pub(crate) fn rotate(request: &Value) -> Result<Value, String> {
    let id = handle_id(request, "shape")?;
    let shape = shape_by_id(id)?;
    let axis = request
        .get("axis")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `axis`".to_string())?;
    let center = request
        .get("center")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let degrees = number(request, "angle")?;
    let Some(delta) = rotation_placement(center, axis, degrees) else {
        return Err("rotate needs a non-zero axis".to_string());
    };
    let moved = backend()?
        .relocate(&shape, &delta)
        .map_err(|error| format!("rotate failed: {error}"))?;
    // As with `translate`, the turn is baked into the geometry and the accumulated
    // placement travels with it, so `.Placement` reports the rotation.
    let placement = delta.compose(&placement_of(id));
    Ok(handle_of_shape_placed(moved, placement))
}

/// The rigid placement of a rotation by `degrees` about the axis through `center`:
/// base `center - R·center`, rotation `R`.
///
/// `None` when `axis` is zero. Shared with the desktop binding's `Shape.rotate`, which
/// used to compose the same placement itself.
pub fn rotation_placement(center: Vector3, axis: Vector3, degrees: f64) -> Option<Placement> {
    if axis.is_null() {
        return None;
    }
    let rotation = Rotation::from_axis_angle(&axis, degrees.to_radians());
    Some(Placement::new(
        center.sub(&rotation.to_matrix().transform(&center)),
        rotation,
    ))
}

/// The matrix of a uniform scale by `factor` about `center`.
///
/// The closed form folds the translation in, so the kernel sees one matrix. Shared with
/// the desktop binding's `Shape.scale`/`scaled`, which used to keep its own copy.
pub fn scale_matrix(factor: f64, center: Vector3) -> Matrix4 {
    let mut values = Matrix4::identity().m;
    values[0] = factor;
    values[5] = factor;
    values[10] = factor;
    values[3] = center.x * (1.0 - factor);
    values[7] = center.y * (1.0 - factor);
    values[11] = center.z * (1.0 - factor);
    Matrix4::from_values(values)
}

/// The matrix of a reflection about the plane through `base` with normal `normal`.
///
/// `None` when `normal` is zero (there is no plane). Shared with the desktop binding's
/// `Shape.mirror`.
pub fn mirror_matrix(normal: Vector3, base: Vector3) -> Option<Matrix4> {
    if normal.length() == 0.0 {
        return None;
    }
    let n = normal.normalize();
    let d = n.x * base.x + n.y * base.y + n.z * base.z;
    let mut values = Matrix4::identity().m;
    values[0] = 1.0 - 2.0 * n.x * n.x;
    values[1] = -2.0 * n.x * n.y;
    values[2] = -2.0 * n.x * n.z;
    values[3] = 2.0 * d * n.x;
    values[4] = values[1];
    values[5] = 1.0 - 2.0 * n.y * n.y;
    values[6] = -2.0 * n.y * n.z;
    values[7] = 2.0 * d * n.y;
    values[8] = values[2];
    values[9] = values[6];
    values[10] = 1.0 - 2.0 * n.z * n.z;
    values[11] = 2.0 * d * n.z;
    Some(Matrix4::from_values(values))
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

/// The sub-shape kind behind an upstream `Shape` type name, for the element verbs.
fn element_kind_from_name(name: &str) -> Option<ElementKind> {
    match name {
        "Vertex" => Some(ElementKind::Vertex),
        "Edge" => Some(ElementKind::Edge),
        "Wire" => Some(ElementKind::Wire),
        "Face" => Some(ElementKind::Face),
        "Shell" => Some(ElementKind::Shell),
        "Solid" => Some(ElementKind::Solid),
        _ => None,
    }
}

/// The points of a shape's vertices, in the kernel's order.
fn vertex_points(backend: &dyn GeometryBackend, shape: &Shape) -> Vec<Vector3> {
    backend
        .elements(shape, ElementKind::Vertex)
        .into_iter()
        .filter_map(|element| backend.vertex_point(&element.shape))
        .collect()
}

/// Whether two vertex sets are equal within `tolerance` (a bijective match).
fn same_vertex_set(first: &[Vector3], second: &[Vector3], tolerance: f64) -> bool {
    if first.len() != second.len() {
        return false;
    }
    let mut unmatched = second.to_vec();
    for point in first {
        let Some(position) = unmatched
            .iter()
            .position(|other| point.distance(other) <= tolerance)
        else {
            return false;
        };
        unmatched.remove(position);
    }
    unmatched.is_empty()
}

/// The normal of a boundary's edges from the first pair of non-parallel tangents.
fn boundary_normal(backend: &dyn GeometryBackend, shape: &Shape) -> Option<Vector3> {
    let mut directions = Vec::new();
    for edge in backend.elements(shape, ElementKind::Edge) {
        if let Ok(curve) = backend.curve_of(&edge.shape) {
            directions.push(curve.tangent_at(0.0));
        }
    }
    for (index, first) in directions.iter().enumerate() {
        for second in directions.iter().skip(index + 1) {
            let normal = first.cross(second);
            if normal.length() > 1e-9 {
                return Some(normal.normalize());
            }
        }
    }
    None
}

/// The plane a shape lies in: `(origin, unit normal)`, or `None` when it is not
/// planar (upstream's `findPlane` and the desktop class's derivation).
fn plane_of(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    tolerance: f64,
) -> Option<(Vector3, Vector3)> {
    let normal = if backend.surface_type(shape).as_deref() == Some("Part::GeomPlane") {
        let wire = backend.outer_wire(shape)?;
        let normal = boundary_normal(backend, &wire)?;
        if backend.orientation(shape) == Some("Reversed") {
            normal.neg()
        } else {
            normal
        }
    } else {
        boundary_normal(backend, shape)?
    };
    let points = vertex_points(backend, shape);
    let origin = *points.first()?;
    let tolerance = if tolerance.is_finite() {
        tolerance.max(1e-12)
    } else {
        1e-12
    };
    if !points
        .iter()
        .all(|point| point.sub(&origin).dot(&normal).abs() <= tolerance)
    {
        return None;
    }
    Some((origin, normal))
}

/// `Shape.findPlane(tol=-1)` — the plane the shape lies in, or `None`.
pub(crate) fn find_plane(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let tolerance = request.get("tol").and_then(Value::as_f64).unwrap_or(-1.0);
    let tolerance = if tolerance < 0.0 { 1e-7 } else { tolerance };
    let backend = backend()?;
    Ok(match plane_of(backend.as_ref(), &shape, tolerance) {
        Some((origin, normal)) => json!({ "plane": {
            "origin": [origin.x, origin.y, origin.z],
            "normal": [normal.x, normal.y, normal.z],
        } }),
        None => json!({ "plane": null }),
    })
}

/// Whether `first` and `second` lie in one plane (`Shape.isCoplanar`).
///
/// The one implementation behind the doorway verb and the desktop's
/// `Part.Shape.isCoplanar` method.
pub fn shapes_are_coplanar(first: &Shape, second: &Shape, tolerance: f64) -> bool {
    shapes_are_coplanar_with(first, second, tolerance, 1e-12)
}

/// The plane a shape lies in (`Shape.findPlane`), for a host calling the seam
/// directly instead of the doorway.
pub fn plane_of_shape(shape: &Shape, tolerance: f64) -> Option<(Vector3, Vector3)> {
    let backend = backend().ok()?;
    plane_of(backend.as_ref(), shape, tolerance)
}

fn shapes_are_coplanar_with(
    first: &Shape,
    second: &Shape,
    tolerance: f64,
    angular: f64,
) -> bool {
    let tolerance = if tolerance < 0.0 { 1e-7 } else { tolerance };
    let Ok(backend) = backend() else {
        return false;
    };
    if backend.same_shape(first, second) {
        return true;
    }
    let (Some((origin1, normal1)), Some((origin2, normal2))) = (
        plane_of(backend.as_ref(), first, tolerance),
        plane_of(backend.as_ref(), second, tolerance),
    ) else {
        return false;
    };
    let delta = origin2.sub(&origin1);
    // Upstream's `gp_Ax3::IsCoplanar`: both origins lie on the other plane and the
    // normals are parallel within the angular tolerance.
    delta.dot(&normal1).abs() <= tolerance.max(1e-12)
        && delta.dot(&normal2).abs() <= tolerance.max(1e-12)
        && normal1.dot(&normal2).abs() >= angular.cos()
}

/// `Shape.isCoplanar(other, tol=-1)` — whether both shapes lie in one plane.
pub(crate) fn is_coplanar(request: &Value) -> Result<Value, String> {
    let first = shape_by_id(handle_id(request, "shape")?)?;
    let second = shape_by_id(handle_id(request, "other")?)?;
    let tolerance = request.get("tol").and_then(Value::as_f64).unwrap_or(-1.0);
    let angular = request.get("atol").and_then(Value::as_f64).unwrap_or(1e-12);
    Ok(json!({ "coplanar": shapes_are_coplanar_with(&first, &second, tolerance, angular) }))
}

/// The 1-based face indexes of two shapes that lie within `tolerance`
/// (`Shape.proximity`), as `(first, second)`.
///
/// Upstream uses `BRepExtrema_ShapeProximity`, which is not in the seam's bridge;
/// this is the same predicate over every face pair with the two-shape distance.
/// Fine for a handful of faces; a large shape pays `faces1 × faces2` distance
/// queries. A non-positive `tolerance` uses the kernel's confusion (1e-7).
pub fn face_proximity(
    first: &Shape,
    second: &Shape,
    tolerance: f64,
) -> Result<(Vec<usize>, Vec<usize>), String> {
    let tolerance = if tolerance > 0.0 { tolerance } else { 1e-7 };
    let backend = backend()?;
    let faces1 = backend.elements(first, ElementKind::Face);
    let faces2 = backend.elements(second, ElementKind::Face);
    let mut indices1 = Vec::new();
    let mut indices2 = Vec::new();
    for (index1, face1) in faces1.iter().enumerate() {
        for (index2, face2) in faces2.iter().enumerate() {
            let close = backend
                .dist_to_shape(&face1.shape, &face2.shape)
                .map(|distance| distance.distance <= tolerance)
                .unwrap_or(false);
            if close {
                if !indices1.contains(&(index1 + 1)) {
                    indices1.push(index1 + 1);
                }
                if !indices2.contains(&(index2 + 1)) {
                    indices2.push(index2 + 1);
                }
            }
        }
    }
    indices1.sort_unstable();
    indices2.sort_unstable();
    Ok((indices1, indices2))
}

/// `Shape.getChildShapes(type, avoid=None)` — sub-shapes of a type, minus those
/// that have an ancestor of `avoid`.
pub(crate) fn get_child_shapes(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let kind = request
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `kind` string".to_string())?;
    let avoid = request.get("avoid").and_then(Value::as_str);
    let shapes = backend()?
        .child_shapes_of_type(&shape, kind, avoid)
        .map_err(|error| format!("getChildShapes failed: {error}"))?;
    Ok(json!({ "shapes": shapes.into_iter().map(handle_of).collect::<Vec<_>>() }))
}

/// `Shape.nullify()` — replace the handle with a null shape.
pub(crate) fn nullify(request: &Value) -> Result<Value, String> {
    let _shape = shape_by_id(handle_id(request, "shape")?)?;
    let null = backend()?
        .null_shape()
        .ok_or_else(|| "the geometry backend cannot represent a null shape".to_string())?;
    Ok(handle_of_shape(null))
}

/// `Shape.makeShapeFromMesh(points, facets, tolerance, sew)` — triangular faces
/// from a mesh, optionally sewn.
pub(crate) fn make_shape_from_mesh(request: &Value) -> Result<Value, String> {
    let points = request
        .get("points")
        .and_then(Value::as_array)
        .ok_or_else(|| "request has no `points` array".to_string())?
        .iter()
        .map(vector)
        .collect::<Result<Vec<_>, _>>()?;
    let facets = request
        .get("facets")
        .and_then(Value::as_array)
        .ok_or_else(|| "request has no `facets` array".to_string())?
        .iter()
        .map(|facet| {
            let items = facet
                .as_array()
                .filter(|items| items.len() == 3)
                .ok_or_else(|| "a facet is three indices".to_string())?;
            let index = |position: usize| {
                items[position]
                    .as_u64()
                    .map(|value| value as usize)
                    .ok_or_else(|| "a facet index is a non-negative integer".to_string())
            };
            Ok([index(0)?, index(1)?, index(2)?])
        })
        .collect::<Result<Vec<[usize; 3]>, String>>()?;
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(1e-6);
    let sew = request.get("sew").and_then(Value::as_bool).unwrap_or(true);
    let shape = backend()?
        .make_shape_from_mesh(&points, &facets, tolerance, sew)
        .map_err(|error| format!("makeShapeFromMesh failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// `Shape.findSubShapesWithSharedVertex(shape, ...)` — the sub-shapes of the
/// probe's kind whose vertex set matches it (the desktop class's kernel).
pub(crate) fn find_shared_vertex(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let target = shape_by_id(handle_id(request, "other")?)?;
    let tolerance = request.get("tol").and_then(Value::as_f64).unwrap_or(1e-7);
    let single = request
        .get("singleResult")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let backend = backend()?;
    let Some(kind) = backend.shape_type(&target).and_then(element_kind_from_name) else {
        return Ok(json!({ "names": [], "shapes": [] }));
    };
    let target_points = vertex_points(backend.as_ref(), &target);
    let mut names = Vec::new();
    let mut shapes = Vec::new();
    for element in backend.elements(&shape, kind) {
        let matches = if target_points.is_empty() {
            backend.same_shape(&element.shape, &target)
        } else {
            same_vertex_set(
                &target_points,
                &vertex_points(backend.as_ref(), &element.shape),
                tolerance,
            )
        };
        if !matches {
            continue;
        }
        names.push(Value::String(element.name));
        shapes.push(handle_of(element.shape));
        if single {
            break;
        }
    }
    Ok(json!({ "names": names, "shapes": shapes }))
}

/// `Shape.dumpToString()` — the kernel's `BRepTools::Dump` text.
pub(crate) fn dump_to_string(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let text = backend()?
        .dump_string(&shape)
        .map_err(|error| format!("dumpToString failed: {error}"))?;
    Ok(json!({ "text": text }))
}

/// `Shape.exportBinary` / `importBinary` — binary BREP as base64 text.
pub(crate) fn dumps_binary(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let bytes = backend()?
        .brep_binary(&shape)
        .map_err(|error| format!("dumpsBinary failed: {error}"))?;
    Ok(json!({ "data": base64_encode(&bytes) }))
}

pub(crate) fn loads_binary(request: &Value) -> Result<Value, String> {
    let bytes = payload_bytes(request)?;
    let shape = backend()?
        .from_brep_binary(&bytes)
        .map_err(|error| format!("loadsBinary failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// `Shape.exportStep` — STEP bytes as base64 text.
pub(crate) fn dumps_step(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let bytes = backend()?
        .step_bytes(&shape)
        .map_err(|error| format!("dumpsStep failed: {error}"))?;
    Ok(json!({ "data": base64_encode(&bytes) }))
}

pub(crate) fn loads_step(request: &Value) -> Result<Value, String> {
    let bytes = payload_bytes(request)?;
    let shape = backend()?
        .from_step_bytes(&bytes)
        .map_err(|error| format!("loadsStep failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// `Shape.exportIges` — IGES bytes as base64 text.
pub(crate) fn dumps_iges(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let bytes = backend()?
        .iges_bytes(&shape)
        .map_err(|error| format!("dumpsIges failed: {error}"))?;
    Ok(json!({ "data": base64_encode(&bytes) }))
}

pub(crate) fn loads_iges(request: &Value) -> Result<Value, String> {
    let bytes = payload_bytes(request)?;
    let shape = backend()?
        .from_iges_bytes(&bytes)
        .map_err(|error| format!("loadsIges failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// The base64 `data` a byte-valued load verb takes back.
fn payload_bytes(request: &Value) -> Result<Vec<u8>, String> {
    let data = request
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `data` string".to_string())?;
    base64_decode(data)
}

/// `Shape.makeEvolved(Profile, …)` — sweep a profile along the spine.
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_evolved(request: &Value) -> Result<Value, String> {
    let spine = shape_by_id(handle_id(request, "shape")?)?;
    let profile = shape_by_id(handle_id(request, "profile")?)?;
    let join = request.get("join").and_then(Value::as_i64).unwrap_or(0) as i32;
    let axe_profile = request
        .get("axeProf")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let solid = request.get("solid").and_then(Value::as_bool).unwrap_or(false);
    let profile_on_spine = request
        .get("profOnSpine")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(1e-7);
    let shape = backend()?
        .make_evolved(
            &spine,
            &profile,
            join,
            axe_profile,
            solid,
            profile_on_spine,
            tolerance,
        )
        .map_err(|error| format!("makeEvolved failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// `Shape.reflectLines(...)` — the outline lines from a view.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reflect_lines(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let view = request
        .get("viewDir")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `viewDir` vector".to_string())?;
    let position = request
        .get("viewPos")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let up = request
        .get("upDir")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 1.0, 0.0));
    let edge_type = request
        .get("edgeType")
        .and_then(Value::as_str)
        .unwrap_or("OutLine");
    let visible = request
        .get("visible")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let on_shape = request
        .get("onShape")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let lines = backend()?
        .reflect_lines(&shape, view, position, up, edge_type, visible, on_shape)
        .map_err(|error| format!("reflectLines failed: {error}"))?;
    Ok(handle_of_shape(lines))
}

/// Base64 for the byte-valued verbs (one implementation in `ferrocad_doc_api`).
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    ferrocad_doc_api::base64::encode(bytes)
}

/// Decode standard base64 (padding optional), ignoring whitespace.
pub(crate) fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    ferrocad_doc_api::base64::decode(text)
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
///
/// A handle parked by a verb carries the sidecar entry. A handle minted from a
/// document property (`property_to_handle_value`) has none, so the stored
/// `ShapeProperty`'s placement is the fallback — that is what makes `obj.Shape`
/// read back the object's datum, not a reset identity.
pub(crate) fn placement_of(id: u64) -> Placement {
    if let Some(placement) = placements()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&id)
        .copied()
    {
        return placement;
    }
    handles::get(id)
        .and_then(|value| {
            value
                .data()
                .as_any()
                .downcast_ref::<ShapeProperty>()
                .map(ShapeProperty::placement)
        })
        .unwrap_or_else(Placement::identity)
}

/// Park `shape` with the `placement` it was produced by.
///
/// The handle carries the kernel's topological kind (`"shapeType"`) so a language
/// facade picks `Part.Face`/`Part.Wire`/… from the handle alone: wrapping a sub-shape
/// then costs no second verb call.
pub(crate) fn handle_of_placed(shape: Shape, placement: Placement) -> Value {
    let kind = crate::registered_backend().and_then(|backend| backend.shape_type(&shape));
    // The placement travels **with** the parked value, not only in the sidecar: when
    // the document stores this handle it stores the extension, and a later
    // `obj.Shape` read mints a fresh id with no sidecar entry.
    let id = handles::insert(ExtensionValue::new(Box::new(ShapeProperty::with_placement(
        shape, placement,
    ))));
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

/// A row-major grid of vectors (`[[[x, y, z], …], …]`).
pub(crate) fn vector_grid(request: &Value, key: &str) -> Result<Vec<Vec<Vector3>>, String> {
    let rows = request
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("request has no `{key}` grid"))?;
    rows.iter()
        .map(|row| {
            row.as_array()
                .ok_or_else(|| format!("`{key}` rows are arrays"))?
                .iter()
                .map(vector)
                .collect()
        })
        .collect()
}
