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

fn is_infinite(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    Ok(serde_json::json!({ "infinite": backend()?.is_infinite(&shape) }))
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

fn proximity(request: &Value) -> Result<Value, String> {
    let first = shape_by_id(handle_id(request, "shape")?)?;
    let second = shape_by_id(handle_id(request, "other")?)?;
    let tolerance = optional_number(request, "tolerance", 0.0);
    let (first, second) = crate::geometry::face_proximity(&first, &second, tolerance)?;
    Ok(serde_json::json!({ "first": first, "second": second }))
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
    let (fused, images) = backend()?
        .general_fuse(&shapes, optional_number(request, "tolerance", 0.0))
        .map_err(|error| format!("generalFuse failed: {error}"))?;
    let images: Vec<Value> = images
        .into_iter()
        .map(|pieces| Value::Array(pieces.into_iter().map(handle_of).collect()))
        .collect();
    let mut answer = handle_of_shape(fused);
    if let Value::Object(map) = &mut answer {
        map.insert("images".to_string(), Value::Array(images));
    }
    Ok(answer)
}

fn is_same(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let other = shape_by_id(handle_id(request, "other")?)?;
    Ok(serde_json::json!({ "same": backend()?.same_shape(&shape, &other) }))
}

fn hash_code(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let hash = backend()?
        .shape_hash(&shape)
        .map_err(|error| format!("hashCode failed: {error}"))?;
    Ok(serde_json::json!({ "hash": hash }))
}

fn dumps(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let brep = backend()?
        .brep_string(&shape)
        .map_err(|error| format!("dumps failed: {error}"))?;
    Ok(serde_json::json!({ "brep": brep }))
}

fn loads(request: &Value) -> Result<Value, String> {
    let brep = request
        .get("brep")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `brep` string".to_string())?;
    let shape = backend()?
        .from_brep_string(brep)
        .map_err(|error| format!("loads failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn dumps_stl(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let deflection = optional_number(request, "deflection", 0.01);
    let bytes = backend()?
        .stl_bytes(&shape, deflection)
        .map_err(|error| format!("dumpsStl failed: {error}"))?;
    Ok(serde_json::json!({ "data": crate::geometry::base64_encode(&bytes) }))
}

fn is_equal(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let other = shape_by_id(handle_id(request, "other")?)?;
    let equal = backend()?
        .is_equal(&shape, &other)
        .map_err(|error| format!("isEqual failed: {error}"))?;
    Ok(serde_json::json!({ "equal": equal }))
}

fn is_partner(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let other = shape_by_id(handle_id(request, "other")?)?;
    let partner = backend()?
        .is_partner(&shape, &other)
        .map_err(|error| format!("isPartner failed: {error}"))?;
    Ok(serde_json::json!({ "partner": partner }))
}

fn is_degenerate(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let degenerate = backend()?
        .is_degenerate(&shape)
        .map_err(|error| format!("isDegenerate failed: {error}"))?;
    Ok(serde_json::json!({ "degenerate": degenerate }))
}

fn is_seam(request: &Value) -> Result<Value, String> {
    let edge = shape_by_id(handle_id(request, "shape")?)?;
    let face = shape_by_id(handle_id(request, "face")?)?;
    let seam = backend()?
        .is_seam(&edge, &face)
        .map_err(|error| format!("isSeam failed: {error}"))?;
    Ok(serde_json::json!({ "seam": seam }))
}

fn orientation(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    Ok(serde_json::json!({ "orientation": backend()?.orientation(&shape) }))
}

fn reversed(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let result = backend()?
        .reversed(&shape)
        .map_err(|error| format!("reversed failed: {error}"))?;
    Ok(handle_of_shape(result))
}

fn with_orientation(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let name = request
        .get("orientation")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `orientation` string".to_string())?;
    let result = backend()?
        .with_orientation(&shape, name)
        .map_err(|error| format!("withOrientation failed: {error}"))?;
    Ok(handle_of_shape(result))
}

fn sub_shapes_of_type(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let kind = request
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `kind` string".to_string())?;
    let handles: Vec<Value> = backend()?
        .sub_shapes_of_type(&shape, kind)
        .into_iter()
        .map(handle_of)
        .collect();
    Ok(serde_json::json!({ "shapes": handles }))
}

fn make_wires(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let tolerance = optional_number(request, "tolerance", 1e-7);
    let wires = backend()?
        .make_wires(&shape, "default", tolerance)
        .map_err(|error| format!("makeWires failed: {error}"))?;
    Ok(handle_of_shape(wires))
}

fn complement(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let result = backend()?
        .complement(&shape)
        .map_err(|error| format!("complement failed: {error}"))?;
    Ok(handle_of_shape(result))
}

fn section(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let other = shape_by_id(handle_id(request, "other")?)?;
    let result = backend()?
        .section(&shape, &other)
        .map_err(|error| format!("section failed: {error}"))?;
    Ok(handle_of_shape(result))
}

fn remove_shape(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let sub = shape_by_id(handle_id(request, "subshape")?)?;
    Ok(handle_of_shape(crate::geometry::remove_shape(&shape, &sub)?))
}

fn replace_shape(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let old = shape_by_id(handle_id(request, "old")?)?;
    let new = shape_by_id(handle_id(request, "newshape")?)?;
    Ok(handle_of_shape(crate::geometry::replace_shape(
        &shape, &old, &new,
    )?))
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

    "isInfinite": "Whether a shape's bounds reach the kernel's infinite value.",
    writes: false,
    args: [ SHAPE ],
    result: "{infinite: boolean}",
    handler: is_infinite,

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

    "proximity": "The face indexes of two shapes within a tolerance.", writes: false,
    args: [
        SHAPE,
        arg("other", Kind::Handle, true, None, "the other shape handle"),
        arg("tolerance", Kind::Number, false, Some("0"), "the proximity tolerance (0 uses 1e-7)"),
    ],
    result: "{first, second}",
    handler: proximity,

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
    result: "{shape, images: [[handle, …], …]}",
    handler: general_fuse,

    "isSame": "Whether two shapes share a kernel shape and location.", writes: false,
    args: [ SHAPE, arg("other", Kind::Handle, true, None, "the other shape handle") ],
    result: "{same: boolean}",
    handler: is_same,

    "isEqual": "Whether two shapes are equal, orientation included.", writes: false,
    args: [ SHAPE, arg("other", Kind::Handle, true, None, "the other shape handle") ],
    result: "{equal: boolean}",
    handler: is_equal,

    "hashCode": "The kernel's shape hash; `isSame` shapes hash alike.", writes: false,
    args: [ SHAPE ],
    result: "{hash}",
    handler: hash_code,

    "dumps": "Serialise a shape to the kernel's ASCII BREP text.", writes: false,
    args: [ SHAPE ],
    result: "{brep}",
    handler: dumps,

    "loads": "Read a shape from ASCII BREP text and park the result.", writes: false,
    args: [ arg("brep", Kind::String, true, None, "BREP text, as `dumps` answered it") ],
    result: "{shape}",
    handler: loads,

    "isPartner": "Whether two shapes are the same body (partners across a move).",
    writes: false,
    args: [ SHAPE, arg("other", Kind::Handle, true, None, "the other shape handle") ],
    result: "{partner: boolean}",
    handler: is_partner,

    "isDegenerate": "Whether an edge collapses to a point.", writes: false,
    args: [ SHAPE ],
    result: "{degenerate: boolean}",
    handler: is_degenerate,

    "isSeam": "Whether an edge is a seam of a face.", writes: false,
    args: [
        SHAPE,
        arg("face", Kind::Handle, true, None, "the face to test the edge against"),
    ],
    result: "{seam: boolean}",
    handler: is_seam,

    "orientation": "Read a shape's orientation (Forward, Reversed, Internal, External).",
    writes: false,
    args: [ SHAPE ],
    result: "{orientation: string|null}",
    handler: orientation,

    "reversed": "Park the same geometry with the reversed orientation.", writes: false,
    args: [ SHAPE ],
    result: "{shape}",
    handler: reversed,

    "withOrientation": "Park the same geometry with a named orientation.", writes: false,
    args: [
        SHAPE,
        arg("orientation", Kind::String, true, None, "Forward, Reversed, Internal or External"),
    ],
    result: "{shape}",
    handler: with_orientation,

    "subShapesOfType": "List the sub-shapes of an aggregate kind (Compound, CompSolid).",
    writes: false,
    args: [
        SHAPE,
        arg("kind", Kind::String, true, None, "the kernel shape type to enumerate"),
    ],
    result: "{shapes}",
    handler: sub_shapes_of_type,

    "makeWires": "Sort a shape's edges into wires and park the compound.", writes: false,
    args: [
        SHAPE,
        arg("tolerance", Kind::Number, false, Some("1e-7"), "the wire-fixing precision"),
    ],
    result: "{shape}",
    handler: make_wires,

    "complement": "Park the shape with the complement of its orientation.", writes: false,
    args: [ SHAPE ],
    result: "{shape}",
    handler: complement,

    "section": "The edges where two shapes meet, as a parked compound.", writes: false,
    args: [ SHAPE, arg("other", Kind::Handle, true, None, "the other shape handle") ],
    result: "{shape}",
    handler: section,

    "removeShape": "Remove a sub-shape from a shape and park the result.", writes: false,
    args: [ SHAPE, arg("subshape", Kind::Handle, true, None, "the sub-shape to remove") ],
    result: "{shape}",
    handler: remove_shape,

    "replaceShape": "Replace a sub-shape and park the result.", writes: false,
    args: [
        SHAPE,
        arg("old", Kind::Handle, true, None, "the sub-shape to replace"),
        arg("newshape", Kind::Handle, true, None, "its replacement"),
    ],
    result: "{shape}",
    handler: replace_shape,

    "nullify": "Replace the handle with a null shape.", writes: false,
    args: [ SHAPE ],
    result: "{shape}",
    handler: crate::geometry::nullify,

    "findPlane": "The plane a shape lies in, or null when it is not planar.", writes: false,
    args: [
        SHAPE,
        arg("tol", Kind::Number, false, Some("-1"), "the coplanarity tolerance"),
    ],
    result: "{plane: {origin, normal}|null}",
    handler: crate::geometry::find_plane,

    "isCoplanar": "Whether two shapes lie in one plane.", writes: false,
    args: [
        SHAPE,
        arg("other", Kind::Handle, true, None, "the other shape handle"),
        arg("tol", Kind::Number, false, Some("-1"), "the linear tolerance"),
    ],
    result: "{coplanar: boolean}",
    handler: crate::geometry::is_coplanar,

    "dumpsStl": "Serialise a shape to binary STL as base64 text.", writes: false,
    args: [
        SHAPE,
        arg("deflection", Kind::Number, false, Some("0.01"), "the linear deflection"),
    ],
    result: "{data: string}",
    handler: dumps_stl,

    "dumpToString": "The kernel's detailed BRepTools dump of a shape.", writes: false,
    args: [ SHAPE ],
    result: "{text}",
    handler: crate::geometry::dump_to_string,

    "dumpsBinary": "Serialise a shape to binary BREP as base64 text.", writes: false,
    args: [ SHAPE ],
    result: "{data}",
    handler: crate::geometry::dumps_binary,

    "loadsBinary": "Read a shape from binary BREP base64 text and park it.", writes: false,
    args: [ arg("data", Kind::String, true, None, "binary BREP, as base64") ],
    result: "{shape}",
    handler: crate::geometry::loads_binary,

    "dumpsStep": "Serialise a shape to STEP as base64 text.", writes: false,
    args: [ SHAPE ],
    result: "{data}",
    handler: crate::geometry::dumps_step,

    "loadsStep": "Read a shape from STEP base64 text and park it.", writes: false,
    args: [ arg("data", Kind::String, true, None, "STEP text, as base64") ],
    result: "{shape}",
    handler: crate::geometry::loads_step,

    "dumpsIges": "Serialise a shape to IGES as base64 text.", writes: false,
    args: [ SHAPE ],
    result: "{data}",
    handler: crate::geometry::dumps_iges,

    "loadsIges": "Read a shape from IGES base64 text and park it.", writes: false,
    args: [ arg("data", Kind::String, true, None, "IGES text, as base64") ],
    result: "{shape}",
    handler: crate::geometry::loads_iges,

    "reflectLines": "The outline lines of a shape from a view, as a compound of edges.",
    writes: false,
    args: [
        SHAPE,
        arg("viewDir", Kind::Vector, true, None, "the view direction"),
        arg("viewPos", Kind::Vector, false, Some("[0,0,0]"), "a point on the view plane"),
        arg("upDir", Kind::Vector, false, Some("[0,1,0]"), "the view's up direction"),
        arg("edgeType", Kind::String, false, Some("OutLine"), "IsoLine, Rg1Line, RgNLine, Sharp or OutLine"),
        arg("visible", Kind::Boolean, false, Some("true"), "visible rather than hidden edges"),
        arg("onShape", Kind::Boolean, false, Some("false"), "return 3D lines on the shape"),
    ],
    result: "{shape}",
    handler: crate::geometry::reflect_lines,
}
