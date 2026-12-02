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
        // The schema is the single source: the names and write flags the router and
        // the sandbox ask about are the descriptors the generators read.
        static VERBS: std::sync::OnceLock<&'static [Verb]> = std::sync::OnceLock::new();
        VERBS.get_or_init(|| {
            let verbs: Vec<Verb> = crate::schema::mesh()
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
        // The mutators are copy-on-write: a handle's payload is shared, so an edit parks
        // a new mesh and the wrapper swaps its handle (the same rule the shape
        // transforms follow). `changed` says whether the op did anything.
        "harmonizeNormals" => mutator(request, |mesh| mesh.harmonize_normals()),
        "decimate" => {
            let mut mesh = mesh_of(request)?;
            let tolerance = request
                .get("tolerance")
                .and_then(Value::as_f64)
                .ok_or_else(|| "decimate needs `tolerance`".to_string())?;
            let reduction = request
                .get("reduction")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let changed = mesh.decimate(tolerance, reduction);
            Ok(changed_park(mesh, changed))
        }
        "removeDuplicatedPoints" => mutator(request, |mesh| mesh.remove_duplicated_points()),
        "removeDuplicatedFacets" => mutator(request, |mesh| mesh.remove_duplicated_facets()),
        "fixDegenerations" => {
            let mut mesh = mesh_of(request)?;
            let epsilon = request.get("epsilon").and_then(Value::as_f64);
            let changed = match epsilon {
                Some(epsilon) => mesh.fix_degenerations_with(epsilon),
                None => mesh.fix_degenerations(),
            };
            Ok(changed_park(mesh, changed))
        }
        "copy" => Ok(park(mesh_of(request)?)),
        "placement" => with_mesh(request, |mesh| {
            json!({ "placement": placement_value(mesh.placement()) })
        }),
        "setPlacement" => {
            let mut mesh = mesh_of(request)?;
            let value = request
                .get("placement")
                .ok_or_else(|| "setPlacement needs `placement`".to_string())?;
            let property = ferrocad_doc_api::value::value_to_property(
                &Property::Placement(mesh.placement()),
                value,
            )?;
            let Property::Placement(placement) = property else {
                return Err("setPlacement: the value is not a placement".to_string());
            };
            mesh.set_placement(placement);
            Ok(park(mesh))
        }
        "countSegments" => with_mesh(request, |mesh| json!({ "count": mesh.count_segments() })),
        "countComponents" => {
            with_mesh(request, |mesh| json!({ "count": mesh.count_components() }))
        }
        "separateComponents" => {
            let mesh = mesh_of(request)?;
            let meshes: Vec<Value> = mesh
                .separate_components()
                .into_iter()
                .map(|component| park(component)["mesh"].clone())
                .collect();
            Ok(json!({ "meshes": meshes }))
        }
        "planarSegments" => {
            let mesh = mesh_of(request)?;
            let deviation = request
                .get("deviation")
                .and_then(Value::as_f64)
                .ok_or_else(|| "planarSegments needs `deviation`".to_string())?;
            let min_facets = request
                .get("minFacets")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            Ok(json!({ "segments": mesh.planar_segments(deviation, min_facets) }))
        }
        "getSelfIntersections" => with_mesh(request, |mesh| {
            let intersections: Vec<Value> = mesh
                .self_intersections()
                .iter()
                .map(|hit| {
                    json!({
                        "first": hit.first,
                        "second": hit.second,
                        "points": [
                            [hit.points[0].x, hit.points[0].y, hit.points[0].z],
                            [hit.points[1].x, hit.points[1].y, hit.points[1].z],
                        ],
                    })
                })
                .collect();
            json!({ "intersections": intersections })
        }),
        "getSegment" => {
            let mesh = mesh_of(request)?;
            let index = request
                .get("index")
                .and_then(Value::as_u64)
                .ok_or_else(|| "getSegment needs `index`".to_string())? as usize;
            let facets = mesh
                .segment(index)
                .ok_or_else(|| format!("no segment {index}"))?;
            Ok(json!({ "facets": facets }))
        }
        "hasNonManifolds" => {
            with_mesh(request, |mesh| json!({ "flag": mesh.has_non_manifolds() }))
        }
        "hasNonUniformOrientedFacets" => with_mesh(request, |mesh| {
            json!({ "flag": mesh.has_non_uniform_oriented_facets() })
        }),
        "hasSelfIntersections" => {
            with_mesh(request, |mesh| json!({ "flag": mesh.has_self_intersections() }))
        }
        // The file formats are byte-valued: the shared class does the file I/O and
        // the doorway carries the bytes as base64, so a host without a filesystem
        // can still round-trip (the same split `part` uses).
        "dumpsStl" => {
            let mesh = mesh_of(request)?;
            let bytes = mesh
                .write_stl_bytes()
                .map_err(|error| format!("dumpsStl failed: {error}"))?;
            Ok(json!({ "data": ferrocad_doc_api::base64::encode(&bytes) }))
        }
        "loadsStl" => {
            let bytes = payload_bytes(request)?;
            let mesh = Mesh::read_stl_from(&bytes)
                .map_err(|error| format!("loadsStl failed: {error}"))?;
            Ok(park(mesh))
        }
        "dumpsBms" => {
            let mesh = mesh_of(request)?;
            let bytes = mesh
                .write_bms_bytes()
                .map_err(|error| format!("dumpsBms failed: {error}"))?;
            Ok(json!({ "data": ferrocad_doc_api::base64::encode(&bytes) }))
        }
        "loadsBms" => {
            let bytes = payload_bytes(request)?;
            let mesh = Mesh::read_bms_from(&bytes)
                .map_err(|error| format!("loadsBms failed: {error}"))?;
            Ok(park(mesh))
        }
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

/// The base64 `data` a byte-valued load verb takes back.
fn payload_bytes(request: &Value) -> Result<Vec<u8>, String> {
    let data = request
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `data` string".to_string())?;
    ferrocad_doc_api::base64::decode(data)
}

/// A placement in the protocol's `{"$": "placement"}` form.
fn placement_value(placement: ferrocad_types::Placement) -> Value {
    ferrocad_doc_api::value::property_to_value(&Property::Placement(placement))
}

/// Run one copy-on-write mutator on the mesh and park the result.
fn mutator(request: &Value, f: impl FnOnce(&mut Mesh) -> bool) -> Result<Value, String> {
    let mut mesh = mesh_of(request)?;
    let changed = f(&mut mesh);
    Ok(changed_park(mesh, changed))
}

/// Park a mesh and report whether the op changed it.
fn changed_park(mesh: Mesh, changed: bool) -> Value {
    let mut value = park(mesh);
    if let Value::Object(map) = &mut value {
        map.insert("changed".to_string(), Value::Bool(changed));
    }
    value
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
