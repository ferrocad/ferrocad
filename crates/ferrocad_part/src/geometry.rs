//! The geometry verbs: shapes over handles, as values.
//!
//! These are the `"part"` namespace of the script doorway (`ferrocad_doc_api`). A kernel
//! shape cannot travel as JSON, so the `make*` verbs park the result in
//! `ferrocad_core::shapes` and answer `{"$": "shape", "id": N}`; every other verb takes
//! that handle back (`volume`, `boundBox`, `tessellate`, `release`).
//!
//! The shared Python `Part` class is written against this, so both engines answer one
//! implementation instead of two. The envelope is the doorway's; a failure is a
//! response, not an exception.

use ferrocad_core::{ExtensionValue, shapes};
use ferrocad_doc_api::namespace::{NamespaceHandler, Verb};
use ferrocad_geom::{
    ElementKind, GeomError, GeometryBackend, OpResult, Shape, TessellationOptions,
};
use ferrocad_types::{Placement, Rotation, Vector3};
use serde_json::{Value, json};

use crate::registered_backend;
use crate::shape_property::ShapeProperty;

/// The `"part"` namespace: these verbs, registered when Part is composed.
pub struct Geometry;

/// The verbs, and the fact that none of them writes the document.
///
/// `release` drops a handle; it does not touch a document. A read-only host may serve
/// all of them, and the registry's size is a host policy, not a sandbox rule.
const VERBS: [Verb; 33] = [
    Verb {
        name: "makeBox",
        writes: false,
    },
    Verb {
        name: "makeCylinder",
        writes: false,
    },
    Verb {
        name: "makeSphere",
        writes: false,
    },
    Verb {
        name: "makeCone",
        writes: false,
    },
    Verb {
        name: "makeCompound",
        writes: false,
    },
    Verb {
        name: "makeWire",
        writes: false,
    },
    Verb {
        name: "makeFace",
        writes: false,
    },
    Verb {
        name: "makePolygon",
        writes: false,
    },
    Verb {
        name: "cut",
        writes: false,
    },
    Verb {
        name: "fuse",
        writes: false,
    },
    Verb {
        name: "common",
        writes: false,
    },
    Verb {
        name: "translate",
        writes: false,
    },
    Verb {
        name: "rotate",
        writes: false,
    },
    Verb {
        name: "setPlacement",
        writes: false,
    },
    Verb {
        name: "volume",
        writes: false,
    },
    Verb {
        name: "massProperties",
        writes: false,
    },
    Verb {
        name: "area",
        writes: false,
    },
    Verb {
        name: "centerOfMass",
        writes: false,
    },
    Verb {
        name: "shapeType",
        writes: false,
    },
    Verb {
        name: "isValid",
        writes: false,
    },
    Verb {
        name: "isNull",
        writes: false,
    },
    Verb {
        name: "surfaceType",
        writes: false,
    },
    Verb {
        name: "surface",
        writes: false,
    },
    Verb {
        name: "outerWire",
        writes: false,
    },
    Verb {
        name: "faces",
        writes: false,
    },
    Verb {
        name: "edges",
        writes: false,
    },
    Verb {
        name: "vertexes",
        writes: false,
    },
    Verb {
        name: "solids",
        writes: false,
    },
    Verb {
        name: "shells",
        writes: false,
    },
    Verb {
        name: "wires",
        writes: false,
    },
    Verb {
        name: "boundBox",
        writes: false,
    },
    Verb {
        name: "tessellate",
        writes: false,
    },
    Verb {
        name: "release",
        writes: false,
    },
];

impl NamespaceHandler for Geometry {
    fn handle(&self, request: &Value) -> Result<Value, String> {
        dispatch(request)
    }

    fn verbs(&self) -> &'static [Verb] {
        &VERBS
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
pub fn dispatch(request: &Value) -> Result<Value, String> {
    let call = request
        .get("call")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `call` name".to_string())?;
    match call {
        "makeBox" => make_box(request),
        "makeCylinder" => make_cylinder(request),
        "makeSphere" => make_sphere(request),
        "makeCone" => make_cone(request),
        "makeCompound" => make_compound(request),
        "makeWire" => make_wire(request),
        "makeFace" => make_face(request),
        "makePolygon" => crate::polygon::make_polygon(request),
        "cut" => boolean(request, Boolean::Cut),
        "fuse" => boolean(request, Boolean::Fuse),
        "common" => boolean(request, Boolean::Common),
        "translate" => translate(request),
        "rotate" => rotate(request),
        "setPlacement" => crate::placement::set_placement(request),
        "volume" => volume(request),
        "massProperties" => mass_properties(request),
        "area" => area(request),
        "centerOfMass" => center_of_mass(request),
        "shapeType" => shape_type(request),
        "isValid" => is_valid(request),
        "isNull" => is_null(request),
        "surfaceType" => crate::surface::surface_type(request),
        "surface" => crate::surface::surface(request),
        "outerWire" => crate::surface::outer_wire(request),
        "faces" => element_list(request, ElementKind::Face),
        "edges" => element_list(request, ElementKind::Edge),
        "vertexes" => element_list(request, ElementKind::Vertex),
        "solids" => element_list(request, ElementKind::Solid),
        "shells" => element_list(request, ElementKind::Shell),
        "wires" => element_list(request, ElementKind::Wire),
        "boundBox" => bound_box(request),
        "tessellate" => tessellate(request),
        "release" => release(request),
        other => Err(format!(
            "unknown call {other:?}; expected makeBox, makeCylinder, makeSphere, makeCone, \
             makeCompound, makeWire, makeFace, makePolygon, cut, fuse, common, translate, \
             rotate, setPlacement, volume, massProperties, area, centerOfMass, shapeType, \
             isValid, isNull, surfaceType, surface, outerWire, faces, edges, vertexes, \
             solids, shells, wires, boundBox, tessellate or release"
        )),
    }
}

fn make_box(request: &Value) -> Result<Value, String> {
    let shape = backend()?
        .make_box(
            number(request, "length")?,
            number(request, "width")?,
            number(request, "height")?,
        )
        .map_err(|error| format!("makeBox failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_cylinder(request: &Value) -> Result<Value, String> {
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

fn make_sphere(request: &Value) -> Result<Value, String> {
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

fn make_cone(request: &Value) -> Result<Value, String> {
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

fn make_compound(request: &Value) -> Result<Value, String> {
    let parts = shape_list(request, "shapes")?;
    let shape = backend()?
        .make_compound(&parts)
        .map_err(|error| format!("makeCompound failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_wire(request: &Value) -> Result<Value, String> {
    let edges = shape_list(request, "edges")?;
    let shape = backend()?
        .make_wire(&edges)
        .map_err(|error| format!("makeWire failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_face(request: &Value) -> Result<Value, String> {
    let wires = shape_list(request, "wires")?;
    let shape = backend()?
        .make_face(&wires)
        .map_err(|error| format!("makeFace failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// The three two-shape booleans, so one function serves all of them.
#[derive(Clone, Copy)]
enum Boolean {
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

fn boolean(request: &Value, kind: Boolean) -> Result<Value, String> {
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
    Ok(handle_of_shape(result.shape))
}

fn translate(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let offset = request
        .get("vector")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `vector`".to_string())?;
    let moved = backend()?
        .relocate(&shape, &Placement::new(offset, Rotation::identity()))
        .map_err(|error| format!("translate failed: {error}"))?;
    Ok(handle_of_shape(moved))
}

fn rotate(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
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
    let placement = Placement::new(
        center.sub(&rotation.to_matrix().transform(&center)),
        rotation,
    );
    let moved = backend()?
        .relocate(&shape, &placement)
        .map_err(|error| format!("rotate failed: {error}"))?;
    Ok(handle_of_shape(moved))
}

fn volume(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        backend
            .mass_properties(shape)
            .map(|mass| json!({ "volume": mass.volume, "area": mass.area }))
            .ok_or_else(|| "the shape has no mass properties".to_string())
    })
}

fn mass_properties(request: &Value) -> Result<Value, String> {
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

fn area(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let mass = backend
            .mass_properties(shape)
            .ok_or_else(|| "the shape has no area".to_string())?;
        Ok(json!({ "area": mass.area }))
    })
}

fn center_of_mass(request: &Value) -> Result<Value, String> {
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

fn shape_type(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        // The kernel reports the topological kind; a null shape is a compound.
        Ok(json!({ "shapeType": backend.shape_type(shape).unwrap_or("Compound") }))
    })
}

fn is_valid(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| Ok(json!({ "valid": backend.is_valid(shape) })))
}

fn is_null(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(json!({ "null": backend.shape_type(shape).is_none() }))
    })
}

/// Park every sub-shape of one kind and answer their handles.
fn element_list(request: &Value, kind: ElementKind) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let handles: Vec<Value> = backend
            .elements(shape, kind)
            .into_iter()
            .map(|element| handle_of(element.shape))
            .collect();
        Ok(json!({ "shapes": handles }))
    })
}

fn bound_box(request: &Value) -> Result<Value, String> {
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

fn tessellate(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let options = TessellationOptions {
            linear_deflection: request.get("tolerance").and_then(Value::as_f64),
            ..TessellationOptions::default()
        };
        let mesh = backend
            .tessellate(shape, &options)
            .map_err(|error| format!("tessellate failed: {error}"))?;
        Ok(json!({
            "triangles": mesh.triangle_count(),
            "edges": mesh.segment_count(),
            "points": mesh.positions.len(),
        }))
    })
}

fn release(request: &Value) -> Result<Value, String> {
    let id = handle_id(request, "shape")?;
    Ok(json!({ "released": shapes::remove(id) }))
}

/// The kernel, or the refusal a host without one answers.
pub(crate) fn backend() -> Result<std::sync::Arc<dyn GeometryBackend>, String> {
    registered_backend().ok_or_else(|| "no geometry kernel is registered in this host".to_string())
}

/// Park `shape` and answer its handle.
pub(crate) fn handle_of(shape: Shape) -> Value {
    let id = shapes::insert(ExtensionValue::new(Box::new(ShapeProperty::new(shape))));
    json!({ "$": "shape", "id": id })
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

/// The shape a handle id parks, cloned out of the table.
pub(crate) fn shape_by_id(id: u64) -> Result<Shape, String> {
    shapes::with(id, |value| {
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
