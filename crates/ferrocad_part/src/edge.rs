//! Edges from an analytic curve description.
//!
//! `makeEdge` is the write side of the `curve` read: it takes the object `curve`
//! answered (a `type` tag plus that kind's frame) and parks the kernel edge a script
//! gets from `Part.LineSegment(...).toShape()`. The two share one shape, so a round
//! trip (`edge.Curve` → tweak → `makeEdge`) keeps the curve's frame.
//!
//! Only kinds the seam can bound are accepted. An infinite line, hyperbola or
//! parabola has no edge, and the refusal says so rather than building something the
//! caller did not ask for — the same limits the desktop's `Part.Line` reports.

use ferrocad_curves::{Arc, Circle, EdgeCurve, Ellipse, EllipticalArc, LineSegment};
use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use ferrocad_types::Vector3;
use serde_json::Value;

use crate::geometry::{backend, handle_of_shape, vector};

/// A required point member of the curve object.
fn point(curve: &Value, key: &str) -> Result<Vector3, String> {
    let value = curve
        .get(key)
        .ok_or_else(|| format!("curve has no `{key}` point"))?;
    vector(value).map_err(|error| format!("curve `{key}`: {error}"))
}

/// An optional point member, defaulting to `fallback`.
fn point_or(curve: &Value, key: &str, fallback: Vector3) -> Result<Vector3, String> {
    match curve.get(key) {
        Some(value) => vector(value).map_err(|error| format!("curve `{key}`: {error}")),
        None => Ok(fallback),
    }
}

/// A required number member of the curve object.
fn number(curve: &Value, key: &str) -> Result<f64, String> {
    curve
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("curve has no `{key}` number"))
}

/// A radius under either the read (`radius`) or the constructor (`radius1`) spelling.
fn radius(curve: &Value, key: &str, alternate: &str) -> Result<f64, String> {
    curve
        .get(key)
        .or_else(|| curve.get(alternate))
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("curve has no `{key}` number"))
}

/// The curve object as the seam's `EdgeCurve`.
///
/// The `type` strings are the ones `curve` reports (`Part::Geom…`); the bare kind
/// names are accepted too so a hand-written request need not know the prefix.
fn edge_curve(curve: &Value) -> Result<EdgeCurve, String> {
    let kind = curve
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "curve has no `type`".to_string())?;
    let failure = |error: ferrocad_curves::CurveError| format!("makeEdge failed: {error}");
    let z_up = Vector3::new(0.0, 0.0, 1.0);
    let edge = match kind {
        "Part::GeomLineSegment" | "LineSegment" | "lineSegment" => {
            let start = point(curve, "start")?;
            let end = point(curve, "end")?;
            EdgeCurve::LineSegment(LineSegment::new(start, end).map_err(failure)?)
        }
        "Part::GeomCircle" | "Circle" | "circle" => {
            let center = point_or(curve, "center", Vector3::zero())?;
            let normal = point_or(curve, "normal", z_up)?;
            let radius = number(curve, "radius")?;
            EdgeCurve::Circle(circle(center, normal, curve, radius).map_err(failure)?)
        }
        "Part::GeomArcOfCircle" | "ArcOfCircle" | "arcOfCircle" => {
            let center = point_or(curve, "center", Vector3::zero())?;
            let normal = point_or(curve, "normal", z_up)?;
            let radius = number(curve, "radius")?;
            let first = number(curve, "first")?;
            let last = number(curve, "last")?;
            let circle = circle(center, normal, curve, radius).map_err(failure)?;
            EdgeCurve::Arc(Arc::new(circle, first, last).map_err(failure)?)
        }
        "Part::GeomEllipse" | "Ellipse" | "ellipse" => {
            EdgeCurve::Ellipse(ellipse(curve, z_up)?)
        }
        "Part::GeomArcOfEllipse" | "ArcOfEllipse" | "arcOfEllipse" => {
            let ellipse = ellipse(curve, z_up)?;
            let first = number(curve, "first")?;
            let last = number(curve, "last")?;
            EdgeCurve::EllipticalArc(EllipticalArc::new(ellipse, first, last).map_err(failure)?)
        }
        "Part::GeomLine" | "Line" => {
            return Err(
                "makeEdge: an infinite line has no edge; build a LineSegment instead".to_string(),
            );
        }
        other => {
            return Err(format!(
                "makeEdge: cannot build an edge from a {other} curve; supported kinds are \
                 LineSegment, Circle, ArcOfCircle, Ellipse and ArcOfEllipse"
            ));
        }
    };
    Ok(edge)
}

/// A circle, keeping the reported `xAxis` frame when the description carries one.
fn circle(
    center: Vector3,
    normal: Vector3,
    curve: &Value,
    radius: f64,
) -> Result<Circle, ferrocad_curves::CurveError> {
    match curve.get("xAxis") {
        Some(axis) => Circle::with_axis(
            center,
            normal,
            vector(axis).unwrap_or(Vector3::new(1.0, 0.0, 0.0)),
            radius,
        ),
        None => Circle::new(center, normal, radius),
    }
}

/// An ellipse, keeping the reported `xAxis` frame when the description carries one.
fn ellipse(curve: &Value, z_up: Vector3) -> Result<Ellipse, String> {
    let center = point_or(curve, "center", Vector3::zero())?;
    let normal = point_or(curve, "normal", z_up)?;
    let major = radius(curve, "majorRadius", "radius1")?;
    let minor = radius(curve, "minorRadius", "radius2")?;
    let failure = |error: ferrocad_curves::CurveError| format!("makeEdge failed: {error}");
    match curve.get("xAxis") {
        Some(axis) => Ellipse::with_axis(
            center,
            normal,
            vector(axis).unwrap_or(Vector3::new(1.0, 0.0, 0.0)),
            major,
            minor,
        )
        .map_err(failure),
        None => Ellipse::new(center, normal, major, minor).map_err(failure),
    }
}

/// Park the edge the request's curve describes (`makeEdge`).
fn make_edge(request: &Value) -> Result<Value, String> {
    let curve = request
        .get("curve")
        .ok_or_else(|| "request has no `curve` object".to_string())?;
    let edge = edge_curve(curve)?;
    let shape = backend()?
        .make_edge(&edge)
        .map_err(|error| format!("makeEdge failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

verb_group! {
    "makeEdge": "Build an edge from an analytic curve description and park it.", writes: false,
    args: [ arg(
        "curve",
        Kind::Any,
        true,
        None,
        "a curve object as `curve` reports it: `type` plus that kind's frame",
    ) ],
    result: "{shape}",
    handler: make_edge,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The reported `curve` object rebuilds the same kind.
    #[test]
    fn the_read_shape_is_the_write_shape() {
        let segment = json!({
            "type": "Part::GeomLineSegment",
            "start": [0.0, 0.0, 0.0],
            "end": [1.0, 0.0, 0.0],
        });
        assert!(matches!(edge_curve(&segment), Ok(EdgeCurve::LineSegment(_))));

        let arc = json!({
            "type": "Part::GeomArcOfCircle",
            "center": [0.0, 0.0, 0.0],
            "normal": [0.0, 0.0, 1.0],
            "radius": 2.0,
            "first": 0.0,
            "last": 1.5,
        });
        assert!(matches!(edge_curve(&arc), Ok(EdgeCurve::Arc(_))));

        let ellipse = json!({
            "type": "Part::GeomEllipse",
            "center": [0.0, 0.0, 0.0],
            "normal": [0.0, 0.0, 1.0],
            "majorRadius": 3.0,
            "minorRadius": 1.0,
        });
        assert!(matches!(edge_curve(&ellipse), Ok(EdgeCurve::Ellipse(_))));
    }

    /// An unbounded curve is refused with a reason, not built wrongly.
    #[test]
    fn an_infinite_line_is_refused() {
        let line = json!({
            "type": "Part::GeomLine",
            "origin": [0.0, 0.0, 0.0],
            "direction": [0.0, 0.0, 1.0],
        });
        let error = edge_curve(&line).unwrap_err();
        assert!(error.contains("infinite line"), "{error}");
    }
}
