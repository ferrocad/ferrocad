//! The surface verbs: what a face's backing surface is.
//!
//! `surface` reports the analytic description the kernel classifies a face's surface
//! into (a plane, cylinder, sphere, cone or torus with its frame), `surfaceType`
//! reports the kernel's own name for it, and `outerWire` parks the boundary wire as a
//! shape handle. All three take a shape handle and none writes the document, so a
//! read-only host may serve them.

use ferrocad_curves::EdgeCurve;
use ferrocad_geom::SurfaceData;
use ferrocad_types::Vector3;
use serde_json::{Value, json};

use crate::geometry::{handle_of, with_shape};

/// The kernel's name for the shape's surface (`Face.Surface.TypeId`).
pub(crate) fn surface_type(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(json!({ "surfaceType": backend.surface_type(shape) }))
    })
}

/// The analytic surface backing the shape, as a tagged value.
pub(crate) fn surface(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(json!({ "surface": surface_to_json(backend.surface_data(shape)) }))
    })
}

/// Park the shape's outer boundary wire and answer its handle (`Face.OuterWire`).
pub(crate) fn outer_wire(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(json!({ "wire": backend.outer_wire(shape).map(handle_of) }))
    })
}

/// The registered type id of the analytic curve behind an edge (`edge.Curve.TypeId`).
pub(crate) fn curve_type(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let curve = backend
            .curve_of(shape)
            .map_err(|error| format!("curveType failed: {error}"))?;
        Ok(json!({ "curveType": curve_type_id(&curve) }))
    })
}

/// The analytic curve behind an edge, as an object tagged by kind.
pub(crate) fn curve(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let curve = backend
            .curve_of(shape)
            .map_err(|error| format!("curve failed: {error}"))?;
        Ok(json!({ "curve": curve_to_json(&curve) }))
    })
}

/// The upstream registered name for a curve kind.
fn curve_type_id(curve: &EdgeCurve) -> &'static str {
    match curve {
        EdgeCurve::Line(_) => "Part::GeomLine",
        EdgeCurve::LineSegment(_) => "Part::GeomLineSegment",
        EdgeCurve::Circle(_) => "Part::GeomCircle",
        EdgeCurve::Arc(_) => "Part::GeomArcOfCircle",
        EdgeCurve::Ellipse(_) => "Part::GeomEllipse",
        EdgeCurve::EllipticalArc(_) => "Part::GeomArcOfEllipse",
        EdgeCurve::Hyperbola(_) => "Part::GeomHyperbola",
        EdgeCurve::ArcOfHyperbola(_) => "Part::GeomArcOfHyperbola",
        EdgeCurve::Parabola(_) => "Part::GeomParabola",
        EdgeCurve::ArcOfParabola(_) => "Part::GeomArcOfParabola",
        EdgeCurve::BezierCurve(_) => "Part::GeomBezierCurve",
        EdgeCurve::BSplineCurve(_) => "Part::GeomBSplineCurve",
        EdgeCurve::OffsetCurve(_) => "Part::GeomOffsetCurve",
    }
}

/// The curve as an object tagged by kind, with the frame the common kinds carry.
fn curve_to_json(curve: &EdgeCurve) -> Value {
    match curve {
        EdgeCurve::Line(line) => json!({
            "type": curve_type_id(curve),
            "origin": point(&line.origin()),
            "direction": point(&line.direction()),
        }),
        EdgeCurve::LineSegment(segment) => json!({
            "type": curve_type_id(curve),
            "start": point(&segment.start()),
            "end": point(&segment.end()),
        }),
        EdgeCurve::Circle(circle) => json!({
            "type": curve_type_id(curve),
            "center": point(&circle.center()),
            "normal": point(&circle.normal()),
            "xAxis": point(&circle.x_axis()),
            "radius": circle.radius(),
        }),
        EdgeCurve::Arc(arc) => {
            let circle = arc.circle();
            json!({
                "type": curve_type_id(curve),
                "center": point(&circle.center()),
                "normal": point(&circle.normal()),
                "xAxis": point(&circle.x_axis()),
                "radius": circle.radius(),
                "first": arc.first(),
                "last": arc.last(),
            })
        }
        EdgeCurve::Ellipse(ellipse) => json!({
            "type": curve_type_id(curve),
            "center": point(&ellipse.center()),
            "normal": point(&ellipse.normal()),
            "xAxis": point(&ellipse.x_axis()),
            "majorRadius": ellipse.major_radius(),
            "minorRadius": ellipse.minor_radius(),
        }),
        EdgeCurve::EllipticalArc(arc) => {
            let ellipse = arc.ellipse();
            json!({
                "type": curve_type_id(curve),
                "center": point(&ellipse.center()),
                "normal": point(&ellipse.normal()),
                "xAxis": point(&ellipse.x_axis()),
                "majorRadius": ellipse.major_radius(),
                "minorRadius": ellipse.minor_radius(),
                "first": arc.first(),
                "last": arc.last(),
            })
        }
        EdgeCurve::BezierCurve(bezier) => json!({
            "type": curve_type_id(curve),
            "degree": bezier.degree(),
            "poles": bezier.poles().iter().map(point).collect::<Vec<_>>(),
            "first": bezier.first(),
            "last": bezier.last(),
        }),
        EdgeCurve::BSplineCurve(bspline) => json!({
            "type": curve_type_id(curve),
            "degree": bspline.degree(),
            "poles": bspline.poles().iter().map(point).collect::<Vec<_>>(),
            "periodic": bspline.is_periodic(),
            "first": bspline.first(),
            "last": bspline.last(),
        }),
        other => json!({ "type": curve_type_id(other) }),
    }
}

/// A `Vector3` as the `[x, y, z]` a script reads.
fn point(v: &Vector3) -> Value {
    json!([v.x, v.y, v.z])
}

/// The surface as `null`, or an object tagged by the variant with its frame.
fn surface_to_json(data: Option<SurfaceData>) -> Value {
    let Some(data) = data else {
        return Value::Null;
    };
    match data {
        SurfaceData::Plane {
            origin,
            x_dir,
            y_dir,
            normal,
        } => json!({
            "type": "plane",
            "origin": point(&origin),
            "xDir": point(&x_dir),
            "yDir": point(&y_dir),
            "normal": point(&normal),
        }),
        SurfaceData::Cylinder {
            origin,
            axis,
            x_dir,
            radius,
            direct,
        } => json!({
            "type": "cylinder",
            "origin": point(&origin),
            "axis": point(&axis),
            "xDir": point(&x_dir),
            "radius": radius,
            "direct": direct,
        }),
        SurfaceData::Sphere {
            center,
            axis,
            x_dir,
            radius,
            direct,
        } => json!({
            "type": "sphere",
            "center": point(&center),
            "axis": point(&axis),
            "xDir": point(&x_dir),
            "radius": radius,
            "direct": direct,
        }),
        SurfaceData::Cone {
            origin,
            axis,
            x_dir,
            radius,
            semi_angle,
            direct,
        } => json!({
            "type": "cone",
            "origin": point(&origin),
            "axis": point(&axis),
            "xDir": point(&x_dir),
            "radius": radius,
            "semiAngle": semi_angle,
            "direct": direct,
        }),
        SurfaceData::Torus {
            center,
            axis,
            x_dir,
            major_radius,
            minor_radius,
            direct,
        } => json!({
            "type": "torus",
            "center": point(&center),
            "axis": point(&axis),
            "xDir": point(&x_dir),
            "majorRadius": major_radius,
            "minorRadius": minor_radius,
            "direct": direct,
        }),
        SurfaceData::Other { type_id } => json!({
            "type": "other",
            "typeId": type_id,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_surface_is_json_null() {
        assert_eq!(surface_to_json(None), Value::Null);
    }

    #[test]
    fn a_segment_is_named_as_upstream_names_it() {
        let segment = ferrocad_curves::LineSegment::new(
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
        )
        .unwrap();
        assert_eq!(
            curve_type_id(&EdgeCurve::LineSegment(segment)),
            "Part::GeomLineSegment"
        );
    }

    #[test]
    fn a_plane_carries_its_frame() {
        let value = surface_to_json(Some(SurfaceData::Plane {
            origin: Vector3::new(0.0, 0.0, 0.0),
            x_dir: Vector3::new(1.0, 0.0, 0.0),
            y_dir: Vector3::new(0.0, 1.0, 0.0),
            normal: Vector3::new(0.0, 0.0, 1.0),
        }));
        assert_eq!(value.get("type").and_then(Value::as_str), Some("plane"));
        assert_eq!(value.get("origin"), Some(&json!([0.0, 0.0, 0.0])));
    }
}
