//! B-spline edges: interpolated through points, or driven by control poles.
//!
//! Both are `Shape` producers over the kernel seam, so a caller keeps a handle and
//! every other verb (`curve`, `volume`, `makeFace`) reads it like any other edge.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use ferrocad_types::Vector3;
use serde_json::Value;

use crate::geometry::{backend, handle_of_shape, vector};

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
}
