//! The `"mesh"` namespace of the script doorway.
//!
//! A triangle mesh cannot cross a JSON doorway, so each verb parks the result in
//! `ferrocad_doc_api::handles` and answers `{"$": "mesh", "id": N}`. This is the same
//! mechanism `ferrocad_part::geometry` uses for shapes, and the tag comes from
//! `MeshProperty` (`ExtensionData::tag`), so the doorway itself never names Mesh.
//!
//! The verbs cover the surface the browser's `Mesh`/`MeshPart` need: construction
//! (`empty`, `fromFacets`, `fromTessellation`, `fromSegmentedTessellation`) and the
//! read-only queries. `MeshPart.meshFromShape` combines these with `Part` in Python,
//! so this crate stays kernel-free (no OCCT, no `ferrocad_part`).

use std::sync::Arc;

use ferrocad_core::{ExtensionValue, Property};
use ferrocad_doc_api::handles;
use ferrocad_doc_api::namespace::{NamespaceHandler, Verb};
use ferrocad_types::Vector3;
use serde_json::{Value, json};

use crate::mesh::Mesh;
use crate::mesh_property::MeshProperty;

/// The `"mesh"` namespace.
pub struct MeshNamespace;

impl NamespaceHandler for MeshNamespace {
    fn handle(&self, request: &Value) -> Result<Value, String> {
        dispatch(request)
    }

    fn verbs(&self) -> &'static [Verb] {
        const VERBS: &[Verb] = &[
            Verb { name: "empty", writes: false },
            Verb { name: "fromFacets", writes: false },
            Verb { name: "fromTessellation", writes: false },
            Verb { name: "fromSegmentedTessellation", writes: false },
            Verb { name: "points", writes: false },
            Verb { name: "facets", writes: false },
            Verb { name: "area", writes: false },
            Verb { name: "volume", writes: false },
            Verb { name: "boundBox", writes: false },
            Verb { name: "countPoints", writes: false },
            Verb { name: "countFacets", writes: false },
            Verb { name: "isSolid", writes: false },
            Verb { name: "isValid", writes: false },
        ];
        VERBS
    }
}

/// Register the `"mesh"` namespace. Idempotent, called from [`crate::register`].
pub fn register() {
    ferrocad_doc_api::namespace::register("mesh", Arc::new(MeshNamespace));
}

/// The JSON entry point, as `Mesh.call(request)`.
pub fn call(request: &str) -> String {
    let mut request: Value = match serde_json::from_str(request) {
        Ok(request) => request,
        Err(error) => {
            return ferrocad_doc_api::error_response(format!("request is not JSON: {error}"));
        }
    };
    match &mut request {
        Value::Object(map) => {
            map.insert("namespace".to_string(), json!("mesh"));
        }
        _ => return ferrocad_doc_api::error_response("request is not a JSON object"),
    }
    ferrocad_doc_api::DocApi::new().call(&request.to_string())
}

/// Drop a mesh handle by id (`Mesh._release`).
pub fn release_handle(id: u64) -> bool {
    handles::remove(id)
}

pub(crate) fn dispatch(request: &Value) -> Result<Value, String> {
    let call = request
        .get("call")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `call` name".to_string())?;
    match call {
        "empty" => Ok(park(Mesh::empty())),
        "fromFacets" => {
            let mesh = Mesh::new(points(request)?, facets(request)?)
                .map_err(|error| format!("fromFacets failed: {error}"))?;
            Ok(park(mesh))
        }
        "fromTessellation" => Ok(park(weld(request)?)),
        "fromSegmentedTessellation" => Ok(park(weld_segments(request)?)),
        "points" => with_mesh(request, |mesh| {
            json!({
                "points": mesh
                    .points()
                    .iter()
                    .map(|point| json!([point.x, point.y, point.z]))
                    .collect::<Vec<_>>(),
            })
        }),
        "facets" => with_mesh(request, |mesh| {
            json!({
                "facets": mesh
                    .facets()
                    .iter()
                    .map(|facet| json!([facet[0], facet[1], facet[2]]))
                    .collect::<Vec<_>>(),
            })
        }),
        "area" => with_mesh(request, |mesh| json!({ "area": mesh.area() })),
        "volume" => with_mesh(request, |mesh| json!({ "volume": mesh.volume() })),
        "boundBox" => with_mesh(request, |mesh| {
            let bounds = mesh.placed_bounds();
            json!({
                "boundBox": {
                    "min": [bounds.min.x, bounds.min.y, bounds.min.z],
                    "max": [bounds.max.x, bounds.max.y, bounds.max.z],
                },
            })
        }),
        "countPoints" => with_mesh(request, |mesh| json!({ "count": mesh.count_points() })),
        "countFacets" => with_mesh(request, |mesh| json!({ "count": mesh.count_facets() })),
        "isSolid" => with_mesh(request, |mesh| json!({ "solid": mesh.is_solid() })),
        "isValid" => with_mesh(request, |mesh| json!({ "valid": mesh.is_valid() })),
        _ => Err(format!("unknown mesh call {call:?}")),
    }
}

/// Park a mesh as a handle, via the extension's own tag.
fn park(mesh: Mesh) -> Value {
    let property = Property::Extension(ExtensionValue::new(Box::new(MeshProperty::new(mesh))));
    json!({ "mesh": ferrocad_doc_api::value::property_to_handle_value(&property) })
}

/// The mesh a request names (`{"mesh": {"$": "mesh", "id": N}}`).
fn mesh_of(request: &Value) -> Result<Mesh, String> {
    let id = request
        .get("mesh")
        .and_then(|mesh| mesh.get("id"))
        .and_then(Value::as_u64)
        .ok_or_else(|| "request has no mesh handle".to_string())?;
    handles::with(id, |value| {
        value
            .data()
            .as_any()
            .downcast_ref::<MeshProperty>()
            .map(|property| property.mesh().clone())
    })
    .flatten()
    .ok_or_else(|| format!("no mesh {id}"))
}

fn with_mesh(
    request: &Value,
    f: impl FnOnce(&Mesh) -> Value,
) -> Result<Value, String> {
    Ok(f(&mesh_of(request)?))
}

/// Points in the request, as `Vector3`s.
fn points(request: &Value) -> Result<Vec<Vector3>, String> {
    let items = request
        .get("points")
        .and_then(Value::as_array)
        .ok_or_else(|| "request has no `points` array".to_string())?;
    items
        .iter()
        .map(|item| {
            let values = item
                .as_array()
                .ok_or_else(|| "a point is three numbers".to_string())?;
            if values.len() != 3 {
                return Err("a point is three numbers".to_string());
            }
            let mut out = [0.0; 3];
            for (slot, value) in out.iter_mut().zip(values) {
                *slot = value
                    .as_f64()
                    .ok_or_else(|| "a point is three numbers".to_string())?;
            }
            Ok(Vector3::new(out[0], out[1], out[2]))
        })
        .collect()
}

/// Facet index triples in the request.
fn facets(request: &Value) -> Result<Vec<[u32; 3]>, String> {
    let items = request
        .get("facets")
        .and_then(Value::as_array)
        .ok_or_else(|| "request has no `facets` array".to_string())?;
    items
        .iter()
        .map(|item| {
            let values = item
                .as_array()
                .ok_or_else(|| "a facet is three indices".to_string())?;
            if values.len() != 3 {
                return Err("a facet is three indices".to_string());
            }
            let mut out = [0u32; 3];
            for (slot, value) in out.iter_mut().zip(values) {
                *slot = value
                    .as_u64()
                    .and_then(|index| u32::try_from(index).ok())
                    .ok_or_else(|| "a facet is three indices".to_string())?;
            }
            Ok(out)
        })
        .collect()
}

/// A tessellation as triangles, welded by coordinate (`fromTessellation`).
fn weld(request: &Value) -> Result<Mesh, String> {
    Mesh::from_tessellation(&points(request)?, &facets(request)?)
        .map_err(|error| format!("fromTessellation failed: {error}"))
}

/// Per-face tessellations welded into one mesh with one segment per part.
fn weld_segments(request: &Value) -> Result<Mesh, String> {
    let parts = request
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| "request has no `parts` array".to_string())?;
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(1e-7);
    let mut segmented = Vec::with_capacity(parts.len());
    for part in parts {
        segmented.push((points(part)?, facets(part)?));
    }
    Mesh::from_segmented_facets(&segmented, tolerance)
        .map_err(|error| format!("fromSegmentedTessellation failed: {error}"))
}
