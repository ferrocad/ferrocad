//! B-spline edges: interpolated through points, or driven by control poles.
//!
//! Both are `Shape` producers over the kernel seam, so a caller keeps a handle and
//! every other verb (`curve`, `volume`, `makeFace`) reads it like any other edge.

use ferrocad_curves::EdgeCurve;
use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use ferrocad_types::Vector3;
use serde_json::{Value, json};

use crate::geometry::{backend, handle_of_shape, vector, with_shape};
use crate::surface::{bspline_edit, bspline_state, bspline_state_json};

/// A `points`/`poles` array, as kernel vectors.
fn point_list(request: &Value, key: &str) -> Result<Vec<Vector3>, String> {
    request
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("request has no `{key}` array"))?
        .iter()
        .map(vector)
        .collect()
}

fn flag(request: &Value, key: &str) -> bool {
    request.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn make_bspline_edge(request: &Value) -> Result<Value, String> {
    let points = point_list(request, "points")?;
    let shape = backend()?
        .make_bspline_edge(&points, flag(request, "periodic"))
        .map_err(|error| format!("makeBSplineEdge failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_bspline_poles(request: &Value) -> Result<Value, String> {
    let poles = point_list(request, "poles")?;
    let degree = request
        .get("degree")
        .and_then(Value::as_i64)
        .unwrap_or(3) as i32;
    let shape = backend()?
        .make_bspline_poles(&poles, degree, flag(request, "periodic"))
        .map_err(|error| format!("makeBSplinePoles failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// The normalised state a description (or an existing B-spline edge) carries.
///
/// The state is the value the shared class holds, so the constructor path and a
/// read of an edge's curve answer the same object. `first`/`last` are derived by
/// the encoder rather than trusted from the request.
fn bspline_curve_state(request: &Value) -> Result<Value, String> {
    if let Some(state) = request.get("state").filter(|value| !value.is_null()) {
        let curve = bspline_state(state)?;
        return Ok(json!({ "state": bspline_state_json(&curve) }));
    }
    if request.get("shape").is_some_and(|value| !value.is_null()) {
        return with_shape(request, |backend, shape| {
            let curve = backend
                .curve_of(shape)
                .map_err(|error| format!("bsplineCurveState failed: {error}"))?;
            let EdgeCurve::BSplineCurve(curve) = curve else {
                return Err("bsplineCurveState: the shape's curve is not a B-spline".to_string());
            };
            Ok(json!({ "state": bspline_state_json(&curve) }))
        });
    }
    Err("request has no `state` or `shape`".to_string())
}

/// Apply one seam edit to the state and answer the state the kernel reports.
fn bspline_curve_edit(request: &Value) -> Result<Value, String> {
    let state = request
        .get("state")
        .ok_or_else(|| "request has no `state` object".to_string())?;
    let curve = bspline_state(state)?;
    let edit = request
        .get("edit")
        .ok_or_else(|| "request has no `edit` object".to_string())?;
    let edit = bspline_edit(edit)?;
    let edited = backend()?
        .bspline_edit(&curve, &edit)
        .map_err(|error| format!("bsplineCurveEdit failed: {error}"))?;
    Ok(json!({ "state": bspline_state_json(&edited) }))
}

/// Build the edge a state describes and park it (`BSplineCurve.toShape()`).
fn bspline_curve_to_shape(request: &Value) -> Result<Value, String> {
    let state = request
        .get("state")
        .ok_or_else(|| "request has no `state` object".to_string())?;
    let curve = bspline_state(state)?;
    let shape = backend()?
        .make_edge(&EdgeCurve::BSplineCurve(curve))
        .map_err(|error| format!("bsplineCurveToShape failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

verb_group! {
    "makeBSplineEdge": "Interpolate a B-spline edge through points and park it.", writes: false,
    args: [
        arg("points", Kind::Array, true, None, "the points the curve passes through"),
        arg("periodic", Kind::Boolean, false, Some("false"), "close the curve"),
    ],
    result: "{shape}",
    handler: make_bspline_edge,

    "makeBSplinePoles": "Build a B-spline edge from control poles and park it.", writes: false,
    args: [
        arg("poles", Kind::Array, true, None, "the control points"),
        arg("degree", Kind::Number, false, Some("3"), "the curve degree"),
        arg("periodic", Kind::Boolean, false, Some("false"), "close the curve"),
    ],
    result: "{shape}",
    handler: make_bspline_poles,

    "bsplineCurveState": "Normalise a B-spline description, or read one off an edge, into the shared state value.", writes: false,
    args: [
        arg("state", Kind::Any, false, None, "degree, poles, weights, knots, mults and periodic"),
        arg("shape", Kind::Any, false, None, "a B-spline edge to read the state from"),
    ],
    result: "{state}",
    handler: bspline_curve_state,

    "bsplineCurveEdit": "Apply one Geom_BSplineCurve mutator to a B-spline state and answer the new state.", writes: false,
    args: [
        arg("state", Kind::Any, true, None, "the B-spline state to edit"),
        arg("edit", Kind::Any, true, None, "`kind` plus that mutator's parameters"),
    ],
    result: "{state}",
    handler: bspline_curve_edit,

    "bsplineCurveToShape": "Build the edge a B-spline state describes and park it.", writes: false,
    args: [
        arg("state", Kind::Any, true, None, "the B-spline state to build"),
    ],
    result: "{shape}",
    handler: bspline_curve_to_shape,
}
