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
use ferrocad_geom::{GeometryBackend, Shape, TessellationOptions};
use ferrocad_types::Vector3;
use serde_json::{Value, json};

use crate::registered_backend;
use crate::shape_property::ShapeProperty;

/// The `"part"` namespace: these verbs, registered when Part is composed.
pub struct Geometry;

/// The verbs, and the fact that none of them writes the document.
///
/// `release` drops a handle; it does not touch a document. A read-only host may serve
/// all of them, and the registry's size is a host policy, not a sandbox rule.
const VERBS: [Verb; 6] = [
    Verb {
        name: "makeBox",
        writes: false,
    },
    Verb {
        name: "makeCylinder",
        writes: false,
    },
    Verb {
        name: "volume",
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
        "volume" => volume(request),
        "boundBox" => bound_box(request),
        "tessellate" => tessellate(request),
        "release" => release(request),
        other => Err(format!(
            "unknown call {other:?}; expected makeBox, makeCylinder, volume, boundBox, tessellate or release"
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

fn volume(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        backend
            .mass_properties(shape)
            .map(|mass| json!({ "volume": mass.volume, "area": mass.area }))
            .ok_or_else(|| "the shape has no mass properties".to_string())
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
fn backend() -> Result<std::sync::Arc<dyn GeometryBackend>, String> {
    registered_backend().ok_or_else(|| "no geometry kernel is registered in this host".to_string())
}

/// Park `shape` and answer its handle.
fn handle_of_shape(shape: Shape) -> Value {
    let id = shapes::insert(ExtensionValue::new(Box::new(ShapeProperty::new(shape))));
    json!({ "shape": { "$": "shape", "id": id } })
}

/// Run `f` on the shape a request's handle names.
fn with_shape<T>(
    request: &Value,
    f: impl FnOnce(&dyn GeometryBackend, &Shape) -> Result<T, String>,
) -> Result<T, String> {
    let id = handle_id(request, "shape")?;
    let backend = backend()?;
    shapes::with(id, |value| {
        let property = value
            .data()
            .as_any()
            .downcast_ref::<ShapeProperty>()
            .ok_or_else(|| format!("handle {id} is not a shape"))?;
        let shape = property
            .shape()
            .ok_or_else(|| format!("shape {id} is empty"))?;
        f(backend.as_ref(), &shape)
    })
    .unwrap_or_else(|| Err(format!("no shape {id}")))
}

/// The `{"$": "shape", "id": N}` handle a request carries.
fn handle_id(request: &Value, key: &str) -> Result<u64, String> {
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
fn number(request: &Value, key: &str) -> Result<f64, String> {
    request
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("request has no `{key}` number"))
}

/// A `[x, y, z]` argument.
fn vector(value: &Value) -> Result<Vector3, String> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 3)
        .ok_or_else(|| "a vector is three numbers".to_string())?;
    let component = |index: usize| items[index].as_f64().unwrap_or(0.0);
    Ok(Vector3::new(component(0), component(1), component(2)))
}
