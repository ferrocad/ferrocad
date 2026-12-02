//! Evaluating a shape at a parameter: the parameter range of an edge or a face, the
//! point at a parameter, and the tangent of a curve.
//!
//! These are the analytic reads a shared `Part` class needs for `Edge.valueAt`,
//! `Face.valueAt`, `Edge.tangentAt` and `ParameterRange`. None of them builds or parks a
//! shape; each answers numbers, so a read-only host may serve them.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use serde_json::{Value, json};

use crate::geometry::{handle_id, handle_of_shape, number, shape_by_id, vector, with_shape};
use crate::schema::SHAPE;

/// An edge's `(first, last)` or a face's `(u0, u1, v0, v1)`.
///
/// Upstream splits this over two properties on two classes (`Edge.ParameterRange` and
/// `Face.ParameterRange`); the doorway has one verb and reports whichever the shape's
/// topological kind calls for, so the class maps it without a second call.
fn parameter_range(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| match backend.shape_type(shape) {
        Some("Edge") => {
            let (first, last) = backend
                .edge_parameter_range(shape)
                .map_err(|error| format!("parameterRange failed: {error}"))?;
            Ok(json!({ "range": [first, last] }))
        }
        Some("Face") => {
            let (u0, u1, v0, v1) = backend
                .face_parameter_range(shape)
                .map_err(|error| format!("parameterRange failed: {error}"))?;
            Ok(json!({ "range": [u0, u1, v0, v1] }))
        }
        other => Err(format!(
            "parameterRange needs an edge or a face, not {}",
            other.unwrap_or("a null shape")
        )),
    })
}

fn value_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let point = backend
            .edge_value_at(shape, number(request, "parameter")?)
            .map_err(|error| format!("valueAt failed: {error}"))?;
        Ok(json!({ "point": [point.x, point.y, point.z] }))
    })
}

fn face_value_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let point = backend
            .face_value_at(shape, number(request, "u")?, number(request, "v")?)
            .map_err(|error| format!("faceValueAt failed: {error}"))?;
        Ok(json!({ "point": [point.x, point.y, point.z] }))
    })
}

/// The required derivative order, `1`–`3` for an edge or `1`–`2` for a face.
fn derivative_order(request: &Value, maximum: i32) -> Result<i32, String> {
    let order = request
        .get("order")
        .and_then(Value::as_i64)
        .ok_or_else(|| "request has no `order` number".to_string())? as i32;
    if !(1..=maximum).contains(&order) {
        return Err(format!("the derivative order is 1..{maximum}, not {order}"));
    }
    Ok(order)
}

fn edge_curvature_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let curvature = backend
            .edge_curvature_at(shape, number(request, "parameter")?)
            .map_err(|error| format!("edgeCurvatureAt failed: {error}"))?;
        Ok(json!({ "curvature": curvature }))
    })
}

fn edge_center_of_curvature_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let point = backend
            .edge_center_of_curvature_at(shape, number(request, "parameter")?)
            .map_err(|error| format!("edgeCenterOfCurvatureAt failed: {error}"))?;
        Ok(json!({ "point": [point.x, point.y, point.z] }))
    })
}

fn edge_derivative_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let derivative = backend
            .edge_derivative_at(
                shape,
                number(request, "parameter")?,
                derivative_order(request, 3)?,
            )
            .map_err(|error| format!("edgeDerivativeAt failed: {error}"))?;
        Ok(json!({ "derivative": [derivative.x, derivative.y, derivative.z] }))
    })
}

fn face_normal_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let normal = backend
            .face_normal_at(shape, number(request, "u")?, number(request, "v")?)
            .map_err(|error| format!("faceNormalAt failed: {error}"))?;
        Ok(json!({ "normal": [normal.x, normal.y, normal.z] }))
    })
}

fn face_curvature_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let (minimum, maximum) = backend
            .face_curvature_at(shape, number(request, "u")?, number(request, "v")?)
            .map_err(|error| format!("faceCurvatureAt failed: {error}"))?;
        Ok(json!({ "curvature": [minimum, maximum] }))
    })
}

fn face_derivative_at(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let (du, dv) = backend
            .face_derivative_at(
                shape,
                number(request, "u")?,
                number(request, "v")?,
                derivative_order(request, 2)?,
            )
            .map_err(|error| format!("faceDerivativeAt failed: {error}"))?;
        Ok(json!({ "derivatives": [[du.x, du.y, du.z], [dv.x, dv.y, dv.z]] }))
    })
}

fn tangent(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let curve = backend
            .curve_of(shape)
            .map_err(|error| format!("tangent failed: {error}"))?;
        let direction = curve.tangent_at(number(request, "parameter")?);
        Ok(json!({ "tangent": [direction.x, direction.y, direction.z] }))
    })
}

fn edge_first_vertex(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let vertex = backend
            .edge_first_vertex(shape)
            .map_err(|error| format!("edgeFirstVertex failed: {error}"))?;
        Ok(handle_of_shape(vertex))
    })
}

fn edge_last_vertex(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let vertex = backend
            .edge_last_vertex(shape)
            .map_err(|error| format!("edgeLastVertex failed: {error}"))?;
        Ok(handle_of_shape(vertex))
    })
}

fn face_curve_on_surface(request: &Value) -> Result<Value, String> {
    let face = shape_by_id(handle_id(request, "shape")?)?;
    let edge = shape_by_id(handle_id(request, "edge")?)?;
    let curve = crate::geometry::backend()?
        .face_curve_on_surface(&face, &edge)
        .map_err(|error| format!("faceCurveOnSurface failed: {error}"))?;
    Ok(json!({ "curve": curve.map(curve_payload) }))
}

/// The JSON description of a 2-D B-spline pcurve.
fn curve_payload(curve: ferrocad_geom::Bspline2dData) -> Value {
    json!({
        "type": "Part::Geom2dBSplineCurve",
        "degree": curve.degree,
        "periodic": curve.periodic,
        "rational": curve.rational,
        "poles": curve.poles.iter().map(|(u, v)| [*u, *v]).collect::<Vec<_>>(),
        "weights": curve.weights,
        "knots": curve.knots,
        "multiplicities": curve.multiplicities,
        "first": curve.first_parameter,
        "last": curve.last_parameter,
    })
}

fn face_uv_nodes(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let nodes = backend
            .face_uv_nodes(shape)
            .map_err(|error| format!("faceUVNodes failed: {error}"))?;
        Ok(json!({ "nodes": nodes }))
    })
}

fn face_is_part_of_domain(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let inside = backend
            .face_is_part_of_domain(shape, number(request, "u")?, number(request, "v")?)
            .map_err(|error| format!("faceIsPartOfDomain failed: {error}"))?;
        Ok(json!({ "partOfDomain": inside }))
    })
}

fn face_validate(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let repaired = backend
            .face_validate(shape)
            .map_err(|error| format!("faceValidate failed: {error}"))?;
        Ok(handle_of_shape(repaired))
    })
}

fn surface_bounds(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let (u1, u2, v1, v2) = backend
            .surface_bounds(shape)
            .map_err(|error| format!("surfaceBounds failed: {error}"))?;
        Ok(json!({ "bounds": [u1, u2, v1, v2] }))
    })
}

fn surface_periodicity(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let (is_u, is_v, u_period, v_period) = backend
            .surface_periodicity(shape)
            .map_err(|error| format!("surfacePeriodicity failed: {error}"))?;
        Ok(json!({
            "isUPeriodic": is_u,
            "isVPeriodic": is_v,
            "UPeriod": u_period,
            "VPeriod": v_period,
        }))
    })
}

fn surface_parameter(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let point = request
            .get("point")
            .map(vector)
            .transpose()?
            .ok_or_else(|| "request has no `point`".to_string())?;
        let (u, v) = backend
            .surface_parameter(shape, point)
            .map_err(|error| format!("surfaceParameter failed: {error}"))?;
        Ok(json!({ "parameter": [u, v] }))
    })
}

fn surface_curvature(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let (minimum, maximum) = backend
            .surface_curvature(shape, number(request, "u")?, number(request, "v")?)
            .map_err(|error| format!("surfaceCurvature failed: {error}"))?;
        Ok(json!({ "curvature": [minimum, maximum] }))
    })
}

fn surface_normal(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let normal = backend
            .surface_normal(shape, number(request, "u")?, number(request, "v")?)
            .map_err(|error| format!("surfaceNormal failed: {error}"))?;
        Ok(json!({ "normal": [normal.x, normal.y, normal.z] }))
    })
}

verb_group! {
    "parameterRange": "An edge's (first, last) or a face's (u0, u1, v0, v1) parameter range.",
    writes: false,
    args: [ SHAPE ],
    result: "{range: [..]}",
    handler: parameter_range,

    "valueAt": "The point on an edge at a parameter.", writes: false,
    args: [
        SHAPE,
        arg("parameter", Kind::Number, true, None, "a parameter in `parameterRange`"),
    ],
    result: "{point: [x, y, z]}",
    handler: value_at,

    "faceValueAt": "The point on a face at (u, v).", writes: false,
    args: [
        SHAPE,
        arg("u", Kind::Number, true, None, "the u parameter"),
        arg("v", Kind::Number, true, None, "the v parameter"),
    ],
    result: "{point: [x, y, z]}",
    handler: face_value_at,

    "tangent": "The unit tangent of an edge's curve at a parameter.", writes: false,
    args: [
        SHAPE,
        arg("parameter", Kind::Number, true, None, "a parameter in `parameterRange`"),
    ],
    result: "{tangent: [x, y, z]}",
    handler: tangent,

    "edgeCurvatureAt": "The curvature of an edge's curve at a parameter.", writes: false,
    args: [
        SHAPE,
        arg("parameter", Kind::Number, true, None, "a parameter in `parameterRange`"),
    ],
    result: "{curvature}",
    handler: edge_curvature_at,

    "edgeCenterOfCurvatureAt": "The centre of curvature of an edge at a parameter.", writes: false,
    args: [
        SHAPE,
        arg("parameter", Kind::Number, true, None, "a parameter in `parameterRange`"),
    ],
    result: "{point: [x, y, z]}",
    handler: edge_center_of_curvature_at,

    "edgeDerivativeAt": "One derivative of an edge's curve at a parameter.", writes: false,
    args: [
        SHAPE,
        arg("parameter", Kind::Number, true, None, "a parameter in `parameterRange`"),
        arg("order", Kind::Number, true, None, "the derivative order (1, 2 or 3)"),
    ],
    result: "{derivative: [x, y, z]}",
    handler: edge_derivative_at,

    "faceNormalAt": "The outward unit normal of a face at (u, v).", writes: false,
    args: [
        SHAPE,
        arg("u", Kind::Number, true, None, "the u parameter"),
        arg("v", Kind::Number, true, None, "the v parameter"),
    ],
    result: "{normal: [x, y, z]}",
    handler: face_normal_at,

    "faceCurvatureAt": "The (min, max) principal curvatures of a face at (u, v).", writes: false,
    args: [
        SHAPE,
        arg("u", Kind::Number, true, None, "the u parameter"),
        arg("v", Kind::Number, true, None, "the v parameter"),
    ],
    result: "{curvature: [min, max]}",
    handler: face_curvature_at,

    "faceDerivativeAt": "The two partial derivatives of a face at (u, v).", writes: false,
    args: [
        SHAPE,
        arg("u", Kind::Number, true, None, "the u parameter"),
        arg("v", Kind::Number, true, None, "the v parameter"),
        arg("order", Kind::Number, true, None, "the derivative order (1 or 2)"),
    ],
    result: "{derivatives: [[x, y, z], [x, y, z]]}",
    handler: face_derivative_at,

    "edgeFirstVertex": "The vertex an edge starts at, in its own orientation.",
    writes: false,
    args: [ SHAPE ],
    result: "{shape: handle}",
    handler: edge_first_vertex,

    "edgeLastVertex": "The vertex an edge ends at, in its own orientation.",
    writes: false,
    args: [ SHAPE ],
    result: "{shape: handle}",
    handler: edge_last_vertex,

    "faceCurveOnSurface": "The 2-D B-spline an edge follows in a face's (u, v) space.",
    writes: false,
    args: [
        SHAPE,
        arg("edge", Kind::Handle, true, None, "an edge handle"),
    ],
    result: "{curve: object|null}",
    handler: face_curve_on_surface,

    "faceUVNodes": "The (u, v) nodes of a face's triangulation.", writes: false,
    args: [ SHAPE ],
    result: "{nodes: [[u, v], ...]}",
    handler: face_uv_nodes,

    "faceIsPartOfDomain": "Whether (u, v) lies inside a face's trimmed domain.",
    writes: false,
    args: [
        SHAPE,
        arg("u", Kind::Number, true, None, "the u parameter"),
        arg("v", Kind::Number, true, None, "the v parameter"),
    ],
    result: "{partOfDomain: boolean}",
    handler: face_is_part_of_domain,

    "faceValidate": "Repair a face's wires and answer the repaired handle.", writes: false,
    args: [ SHAPE ],
    result: "{shape: handle}",
    handler: face_validate,

    "surfaceBounds": "The untrimmed (u1, u2, v1, v2) bounds of a face's surface.",
    writes: false,
    args: [ SHAPE ],
    result: "{bounds: [u1, u2, v1, v2]}",
    handler: surface_bounds,

    "surfacePeriodicity": "A face's surface periodicity: the two flags and the two periods.",
    writes: false,
    args: [ SHAPE ],
    result: "{isUPeriodic, isVPeriodic, UPeriod, VPeriod}",
    handler: surface_periodicity,

    "surfaceParameter": "The (u, v) of a point on a face's surface.", writes: false,
    args: [
        SHAPE,
        arg("point", Kind::Vector, true, None, "the point to project"),
    ],
    result: "{parameter: [u, v]}",
    handler: surface_parameter,

    "surfaceCurvature": "The (min, max) principal curvatures of a face's surface at (u, v).",
    writes: false,
    args: [
        SHAPE,
        arg("u", Kind::Number, true, None, "the u parameter"),
        arg("v", Kind::Number, true, None, "the v parameter"),
    ],
    result: "{curvature: [min, max]}",
    handler: surface_curvature,

    "surfaceNormal": "The surface normal at (u, v), without the face orientation.",
    writes: false,
    args: [
        SHAPE,
        arg("u", Kind::Number, true, None, "the u parameter"),
        arg("v", Kind::Number, true, None, "the v parameter"),
    ],
    result: "{normal: [x, y, z]}",
    handler: surface_normal,
}
