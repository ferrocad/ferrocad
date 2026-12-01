//! Whole-shape operations: copies and conversions, and the measurements that are not
//! mass properties (distance, containment, tolerance, closure).
//!
//! These are the verbs a shared `Part` class needs beside the builders and the reads:
//! they take shape handles and either answer a value or park a new handle.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use serde_json::Value;

use crate::geometry::{
    backend, handle_id, handle_of, handle_of_shape, number, shape_by_id, shape_list, vector,
};
use crate::schema::SHAPE;

/// An optional number argument.
fn optional_number(request: &Value, key: &str, default: f64) -> f64 {
    request.get(key).and_then(Value::as_f64).unwrap_or(default)
}

/// An optional boolean argument.
fn optional_flag(request: &Value, key: &str) -> bool {
    request.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn copy_shape(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let copy = backend()?
        .copy_shape(&shape)
        .map_err(|error| format!("copyShape failed: {error}"))?;
    Ok(handle_of_shape(copy))
}

fn to_nurbs(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let converted = backend()?
        .to_nurbs(&shape)
        .map_err(|error| format!("toNurbs failed: {error}"))?;
    Ok(handle_of_shape(converted))
}

fn clean(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    // `None` means the kernel had nothing to unify; the geometry is unchanged either
    // way, so the answer is still a handle over that geometry.
    let cleaned = backend()?.clean(&shape).unwrap_or(shape);
    Ok(handle_of_shape(cleaned))
}

fn refine(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let refined = backend()?
        .refine(&shape)
        .map(|result| result.shape)
        .unwrap_or(shape);
    Ok(handle_of_shape(refined))
}

fn is_closed(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let closed = backend()?
        .is_closed(&shape)
        .map_err(|error| format!("isClosed failed: {error}"))?;
    Ok(serde_json::json!({ "closed": closed }))
}

fn get_tolerance(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let tolerance = backend()?
        .shape_tolerance(&shape)
        .map_err(|error| format!("getTolerance failed: {error}"))?;
    Ok(serde_json::json!({ "tolerance": tolerance }))
}

fn is_inside(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let point = request
        .get("point")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `point`".to_string())?;
    let inside = backend()?
        .is_inside(
            &shape,
            point,
            optional_number(request, "tolerance", 0.0),
            optional_flag(request, "checkFace"),
        )
        .map_err(|error| format!("isInside failed: {error}"))?;
    Ok(serde_json::json!({ "inside": inside }))
}

fn dist_to_shape(request: &Value) -> Result<Value, String> {
    let first = shape_by_id(handle_id(request, "shape")?)?;
    let second = shape_by_id(handle_id(request, "other")?)?;
    let distance = backend()?
        .dist_to_shape(&first, &second)
        .map_err(|error| format!("distToShape failed: {error}"))?;
    Ok(serde_json::json!({
        "distance": distance.distance,
        "first": [distance.first.x, distance.first.y, distance.first.z],
        "second": [distance.second.x, distance.second.y, distance.second.z],
    }))
}

fn optimal_bound_box(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let bounds = backend()?.optimal_bounds(
        &shape,
        optional_flag(request, "useTriangulation"),
        optional_flag(request, "useTolerance"),
    );
    Ok(match bounds {
        Some((min, max)) => serde_json::json!({
            "boundBox": {
                "min": [min.x, min.y, min.z],
                "max": [max.x, max.y, max.z],
                "valid": true,
            }
        }),
        None => serde_json::json!({
            "boundBox": { "min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0], "valid": false }
        }),
    })
}

fn slice(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let direction = request
        .get("direction")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `direction`".to_string())?;
    let wires = backend()?
        .slice(&shape, direction, number(request, "distance")?)
        .map_err(|error| format!("slice failed: {error}"))?;
    let handles: Vec<Value> = wires.into_iter().map(handle_of).collect();
    Ok(serde_json::json!({ "shapes": handles }))
}

fn general_fuse(request: &Value) -> Result<Value, String> {
    let shapes = shape_list(request, "shapes")?;
    let (fused, _images) = backend()?
        .general_fuse(&shapes, optional_number(request, "tolerance", 0.0))
        .map_err(|error| format!("generalFuse failed: {error}"))?;
    Ok(handle_of_shape(fused))
}

verb_group! {
    "copyShape": "Copy a shape and park the copy.", writes: false,
    args: [ SHAPE ],
    result: "{shape}",
    handler: copy_shape,

    "toNurbs": "Convert every curve and surface to NURBS and park the result.",
    writes: false,
    args: [ SHAPE ],
    result: "{shape}",
    handler: to_nurbs,

    "clean": "Unify a shape's redundant edges and park the result.", writes: false,
    args: [ SHAPE ],
    result: "{shape}",
    handler: clean,

    "refine": "Remove a shape's splitter edges and park the result.", writes: false,
    args: [ SHAPE ],
    result: "{shape}",
    handler: refine,

    "isClosed": "Whether a shape is closed in the kernel's sense.", writes: false,
    args: [ SHAPE ],
    result: "{closed: boolean}",
    handler: is_closed,

    "getTolerance": "Read a shape's geometric tolerance.", writes: false,
    args: [ SHAPE ],
    result: "{tolerance: number}",
    handler: get_tolerance,

    "isInside": "Whether a point lies inside a shape.", writes: false,
    args: [
        SHAPE,
        arg("point", Kind::Vector, true, None, "the point to test"),
        arg("tolerance", Kind::Number, false, Some("0"), "the containment tolerance"),
        arg("checkFace", Kind::Boolean, false, Some("false"), "count the boundary face"),
    ],
    result: "{inside: boolean}",
    handler: is_inside,

    "distToShape": "Measure the shortest distance between two shapes.", writes: false,
    args: [
        SHAPE,
        arg("other", Kind::Handle, true, None, "the other shape handle"),
    ],
    result: "{distance, first: [x, y, z], second: [x, y, z]}",
    handler: dist_to_shape,

    "optimalBoundBox": "Measure a shape's tighter, oriented bounds.", writes: false,
    args: [
        SHAPE,
        arg("useTriangulation", Kind::Boolean, false, Some("false"), "use the mesh's points"),
        arg("useTolerance", Kind::Boolean, false, Some("false"), "grow the box by the tolerance"),
    ],
    result: "{boundBox: {min, max, valid}}",
    handler: optimal_bound_box,

    "slice": "Where a shape meets a plane, as wire handles.", writes: false,
    args: [
        SHAPE,
        arg("direction", Kind::Vector, true, None, "the plane's normal"),
        arg("distance", Kind::Number, true, None, "how far along the normal the plane sits"),
    ],
    result: "{shapes}",
    handler: slice,

    "generalFuse": "Fuse any number of shapes in one operation and park the result.",
    writes: false,
    args: [
        arg("shapes", Kind::Array, true, None, "shape handles to fuse"),
        arg("tolerance", Kind::Number, false, Some("0"), "the fuzzy tolerance"),
    ],
    result: "{shape}",
    handler: general_fuse,
}
