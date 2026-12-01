//! `Part.makePolygon`: a wire of straight segments through `points`.
//!
//! The analytic curve list comes from [`ferrocad_curves::polygon`], so the duplicate
//! point rules and the closing segment are the same ones a sketch proxy sees. Only
//! turning each [`EdgeCurve`](ferrocad_curves::EdgeCurve) into a shape, and joining
//! them, needs the kernel.

use serde_json::Value;

use crate::geometry::{backend, handle_of_shape, vector};

/// The `makePolygon` verb: a wire through the request's `points`.
///
/// `closed` is optional and defaults to `false`; a closed chain gets the extra
/// segment back to the first point.
pub(crate) fn make_polygon(request: &Value) -> Result<Value, String> {
    let points = request
        .get("points")
        .and_then(Value::as_array)
        .ok_or_else(|| "request has no `points` array".to_string())?
        .iter()
        .map(vector)
        .collect::<Result<Vec<_>, _>>()?;
    let closed = request
        .get("closed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let curves = ferrocad_curves::polygon(&points, closed)
        .map_err(|error| format!("makePolygon failed: {error}"))?;
    let backend = backend()?;
    let edges = curves
        .iter()
        .map(|curve| {
            backend
                .make_edge(curve)
                .map_err(|error| format!("makePolygon failed: {error}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let wire = backend
        .make_wire(&edges)
        .map_err(|error| format!("makePolygon failed: {error}"))?;
    Ok(handle_of_shape(wire))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn an_empty_polygon_is_too_few_points() {
        let error = super::make_polygon(&json!({ "points": [] }))
            .expect_err("an empty point list builds no wire");
        assert!(error.contains("too few"), "{error}");
    }
}
