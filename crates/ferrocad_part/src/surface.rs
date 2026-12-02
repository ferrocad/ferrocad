//! The surface verbs: what a face's backing surface is.
//!
//! `surface` reports the analytic description the kernel classifies a face's surface
//! into (a plane, cylinder, sphere, cone or torus with its frame), `surfaceType`
//! reports the kernel's own name for it, and `outerWire` parks the boundary wire as a
//! shape handle. All three take a shape handle and none writes the document, so a
//! read-only host may serve them.
//!
//! [`surface_spec`] is the inverse of that report: it turns the object `surface`
//! answered back into the constructor-side [`SurfaceSpec`], so a script can describe a
//! face's surface and then build a new face on it.

use ferrocad_curves::{EdgeCurve, NurbsCurve};
use ferrocad_geom::{BsplineEdit, SurfaceData, SurfaceSpec};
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

/// A `poles` array of a B-spline state.
fn spline_points(state: &Value) -> Result<Vec<Vector3>, String> {
    state
        .get("poles")
        .and_then(Value::as_array)
        .ok_or_else(|| "the B-spline state has no `poles` array".to_string())?
        .iter()
        .map(crate::geometry::vector)
        .collect()
}

/// An optional state field, treating JSON `null` like an absent field.
fn spline_field<'a>(state: &'a Value, key: &str) -> Option<&'a Value> {
    match state.get(key) {
        None | Some(Value::Null) => None,
        Some(value) => Some(value),
    }
}

/// An optional `key` array of numbers.
fn spline_floats(state: &Value, key: &str) -> Result<Option<Vec<f64>>, String> {
    match spline_field(state, key) {
        None => Ok(None),
        Some(value) => value
            .as_array()
            .ok_or_else(|| format!("the B-spline `{key}` is not an array"))?
            .iter()
            .map(|item| {
                item.as_f64()
                    .ok_or_else(|| format!("the B-spline `{key}` must hold numbers"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
    }
}

/// An optional `key` array of integers.
fn spline_integers(state: &Value, key: &str) -> Result<Option<Vec<i32>>, String> {
    match spline_field(state, key) {
        None => Ok(None),
        Some(value) => value
            .as_array()
            .ok_or_else(|| format!("the B-spline `{key}` is not an array"))?
            .iter()
            .map(|item| {
                item.as_i64()
                    .map(|number| number as i32)
                    .ok_or_else(|| format!("the B-spline `{key}` must hold integers"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
    }
}

/// The normalised B-spline a state object describes.
///
/// The fields are the whole control-point description plus the derived range:
/// `degree`, `poles`, `weights`, the distinct `knots`, their `mults` and the
/// `periodic` flag (`first`/`last`/`rational` are outputs the encoder adds). The
/// guesses for an omitted knot vector and multiplicity list are the desktop
/// constructor's (`Part.BSplineCurve(poles)`): a uniform vector on `[0, 1]`, simple
/// inner knots and `degree + 1` end multiplicities (a periodic curve keeps every
/// multiplicity at one).
pub(crate) fn bspline_state(state: &Value) -> Result<NurbsCurve, String> {
    let poles = spline_points(state)?;
    if poles.len() < 2 {
        return Err("a B-spline needs at least two poles".to_string());
    }
    let periodic = state
        .get("periodic")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let given_knots = spline_floats(state, "knots")?;
    let given_mults = spline_integers(state, "mults")?;
    let given_weights = spline_floats(state, "weights")?;

    let count = poles.len() as i32;
    let mut degree = state
        .get("degree")
        .and_then(Value::as_i64)
        .map(|degree| degree as i32)
        .unwrap_or(3);

    // The degree is capped only when the caller supplied neither knots nor
    // multiplicities, exactly as the desktop constructor does: an explicit knot
    // vector is taken as authoritative (and the sum check below validates it).
    let knot_count = match (&given_mults, &given_knots) {
        (Some(mults), Some(knots)) => {
            if mults.len() != knots.len() {
                return Err("number of knots and mults mismatch".to_string());
            }
            mults.len()
        }
        (Some(mults), None) => mults.len(),
        (None, Some(knots)) => knots.len(),
        (None, None) => {
            if periodic {
                if count < degree {
                    degree = count;
                }
                (count + 1) as usize
            } else {
                if count <= degree {
                    degree = count - 1;
                }
                (count - degree + 1) as usize
            }
        }
    };
    if degree < 1 {
        return Err("the B-spline degree must be at least one".to_string());
    }
    if knot_count == 0 {
        return Err("the B-spline has no knots".to_string());
    }

    let mults = match given_mults {
        Some(mults) => mults,
        None => {
            let mut guessed = vec![1; knot_count];
            if !periodic {
                guessed[0] = degree + 1;
                guessed[knot_count - 1] = degree + 1;
            }
            guessed
        }
    };
    if mults.len() >= 3 {
        for multiplicity in &mults[1..mults.len() - 1] {
            if *multiplicity > degree {
                return Err("multiplicity of inner knot higher than degree".to_string());
            }
        }
    }

    let knots = match given_knots {
        Some(knots) => knots,
        None if knot_count == 1 => vec![0.0],
        None => (0..knot_count)
            .map(|index| index as f64 / (knot_count - 1) as f64)
            .collect(),
    };

    let weights = match given_weights {
        Some(weights) => {
            if weights.len() != poles.len() {
                return Err("number of poles and weights mismatch".to_string());
            }
            weights
        }
        None => vec![1.0; poles.len()],
    };

    let sum: i32 = if periodic {
        mults[..mults.len().saturating_sub(1)].iter().sum()
    } else {
        mults.iter().sum()
    };
    let consistent = if periodic {
        sum == count
    } else {
        sum - degree - 1 == count
    };
    if !consistent {
        return Err("number of poles and sum of mults mismatch".to_string());
    }

    let built = if periodic {
        NurbsCurve::new_periodic(degree, knots, mults, poles, weights)
    } else {
        NurbsCurve::new(degree, knots, mults, poles, weights)
    };
    built.map_err(|error| format!("the B-spline state is invalid: {error}"))
}

/// A normalised B-spline as the state object the shared class holds.
pub(crate) fn bspline_state_json(curve: &NurbsCurve) -> Value {
    json!({
        "degree": curve.degree(),
        "poles": curve.poles().iter().map(point).collect::<Vec<_>>(),
        "weights": curve.weights(),
        "knots": curve.knots(),
        "mults": curve.mults(),
        "periodic": curve.is_periodic(),
        "rational": curve.is_rational(),
        "first": curve.first(),
        "last": curve.last(),
    })
}

/// An integer member of an edit object.
fn edit_integer(edit: &Value, key: &str) -> Result<i32, String> {
    edit.get(key)
        .and_then(Value::as_i64)
        .map(|number| number as i32)
        .ok_or_else(|| format!("the B-spline edit has no `{key}` integer"))
}

/// A number member of an edit object.
fn edit_number(edit: &Value, key: &str) -> Result<f64, String> {
    edit.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("the B-spline edit has no `{key}` number"))
}

/// One [`BsplineEdit`] from the edit object the shared class sends.
///
/// `kind` names the OCCT mutator and every other member is that mutator's
/// parameter, so the doorway carries every seam edit without a second editing
/// vocabulary.
pub(crate) fn bspline_edit(edit: &Value) -> Result<BsplineEdit, String> {
    let kind = edit
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "the B-spline edit has no `kind`".to_string())?;
    Ok(match kind {
        "increaseDegree" => BsplineEdit::IncreaseDegree {
            degree: edit_integer(edit, "degree")?,
        },
        "increaseMultiplicity" => BsplineEdit::IncreaseMultiplicity {
            index: edit_integer(edit, "index")?,
            multiplicity: edit_integer(edit, "multiplicity")?,
        },
        "increaseMultiplicityRange" => BsplineEdit::IncreaseMultiplicityRange {
            from_index: edit_integer(edit, "fromIndex")?,
            to_index: edit_integer(edit, "toIndex")?,
            multiplicity: edit_integer(edit, "multiplicity")?,
        },
        "incrementMultiplicity" => BsplineEdit::IncrementMultiplicity {
            from_index: edit_integer(edit, "fromIndex")?,
            to_index: edit_integer(edit, "toIndex")?,
            increment: edit_integer(edit, "increment")?,
        },
        "insertKnots" => BsplineEdit::InsertKnots {
            knots: spline_floats(edit, "knots")?
                .ok_or_else(|| "the B-spline edit has no `knots` array".to_string())?,
            multiplicities: spline_integers(edit, "mults")?
                .ok_or_else(|| "the B-spline edit has no `mults` array".to_string())?,
            tolerance: edit
                .get("tolerance")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            add: edit.get("add").and_then(Value::as_bool).unwrap_or(true),
        },
        "setKnot" => BsplineEdit::SetKnot {
            index: edit_integer(edit, "index")?,
            value: edit_number(edit, "value")?,
            multiplicity: edit
                .get("multiplicity")
                .and_then(Value::as_i64)
                .map(|multiplicity| multiplicity as i32),
        },
        "segment" => BsplineEdit::Segment {
            u1: edit_number(edit, "first")?,
            u2: edit_number(edit, "last")?,
        },
        "removeKnot" => BsplineEdit::RemoveKnot {
            index: edit_integer(edit, "index")?,
            multiplicity: edit_integer(edit, "multiplicity")?,
            tolerance: edit
                .get("tolerance")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
        },
        "setPeriodicity" => BsplineEdit::SetPeriodicity {
            periodic: edit.get("periodic").and_then(Value::as_bool).unwrap_or(true),
        },
        other => return Err(format!("unknown B-spline edit {other:?}")),
    })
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

/// A field of the described surface, or the refusal naming it.
fn field<'a>(object: &'a Value, key: &str) -> Result<&'a Value, String> {
    object
        .get(key)
        .ok_or_else(|| format!("surface has no `{key}`"))
}

/// A `[x, y, z]` field of the described surface.
fn vector_field(object: &Value, key: &str) -> Result<Vector3, String> {
    crate::geometry::vector(field(object, key)?)
        .map_err(|_| format!("surface `{key}` is not three numbers"))
}

/// A number field of the described surface.
fn number_field(object: &Value, key: &str) -> Result<f64, String> {
    field(object, key)?
        .as_f64()
        .ok_or_else(|| format!("surface `{key}` is not a number"))
}

/// A boolean field of the described surface.
fn bool_field(object: &Value, key: &str) -> Result<bool, String> {
    field(object, key)?
        .as_bool()
        .ok_or_else(|| format!("surface `{key}` is not a boolean"))
}

/// The surface `surface_to_json` described, as a spec the kernel can build on.
///
/// Accepts either the object `surface` answered or the whole `{"surface": {...}}`
/// answer, so the reply can be handed straight to `makeFaceOnSurface`/
/// `makeFaceOnBand`. Every elementary kind round-trips except `other`: its only
/// recorded fact is a type id, which is not enough to rebuild the surface.
pub(crate) fn surface_spec(value: &Value) -> Result<SurfaceSpec, String> {
    let object = value.get("surface").unwrap_or(value);
    if object.is_null() {
        return Err("surface is null: there is no surface to build on".to_string());
    }
    match object.get("type").and_then(Value::as_str) {
        Some("plane") => {
            // `SurfaceData::Plane` carries both in-plane directions; the spec keeps
            // the handedness that says whether `y_dir` is `normal × x_dir`.
            let origin = vector_field(object, "origin")?;
            let x_dir = vector_field(object, "xDir")?;
            let y_dir = vector_field(object, "yDir")?;
            let normal = vector_field(object, "normal")?;
            let direct = normal.cross(&x_dir).dot(&y_dir) > 0.0;
            Ok(SurfaceSpec::Plane {
                origin,
                normal,
                x_dir,
                direct,
            })
        }
        Some("cylinder") => Ok(SurfaceSpec::Cylinder {
            origin: vector_field(object, "origin")?,
            axis: vector_field(object, "axis")?,
            x_dir: vector_field(object, "xDir")?,
            radius: number_field(object, "radius")?,
            direct: bool_field(object, "direct")?,
        }),
        Some("sphere") => Ok(SurfaceSpec::Sphere {
            center: vector_field(object, "center")?,
            axis: vector_field(object, "axis")?,
            x_dir: vector_field(object, "xDir")?,
            radius: number_field(object, "radius")?,
            direct: bool_field(object, "direct")?,
        }),
        Some("cone") => Ok(SurfaceSpec::Cone {
            origin: vector_field(object, "origin")?,
            axis: vector_field(object, "axis")?,
            x_dir: vector_field(object, "xDir")?,
            radius: number_field(object, "radius")?,
            semi_angle: number_field(object, "semiAngle")?,
            direct: bool_field(object, "direct")?,
        }),
        Some("torus") => Ok(SurfaceSpec::Torus {
            center: vector_field(object, "center")?,
            axis: vector_field(object, "axis")?,
            x_dir: vector_field(object, "xDir")?,
            major_radius: number_field(object, "majorRadius")?,
            minor_radius: number_field(object, "minorRadius")?,
            direct: bool_field(object, "direct")?,
        }),
        // Only the type id survives in `other`, so there is nothing to rebuild from.
        Some("other") => Err(
            "surface type `other` cannot be rebuilt: the kernel reports only its type id"
                .to_string(),
        ),
        Some(other) => Err(format!(
            "unknown surface type {other:?}: expected plane, cylinder, sphere, cone or torus"
        )),
        None => Err("surface has no `type`".to_string()),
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

    #[test]
    fn a_reported_plane_parses_back_into_its_spec() {
        let data = SurfaceData::Plane {
            origin: Vector3::new(1.0, 2.0, 3.0),
            x_dir: Vector3::new(0.0, 1.0, 0.0),
            y_dir: Vector3::new(-1.0, 0.0, 0.0),
            normal: Vector3::new(0.0, 0.0, 1.0),
        };
        let parsed = surface_spec(&surface_to_json(Some(data))).expect("a plane spec");
        assert_eq!(
            parsed,
            SurfaceSpec::Plane {
                origin: Vector3::new(1.0, 2.0, 3.0),
                normal: Vector3::new(0.0, 0.0, 1.0),
                x_dir: Vector3::new(0.0, 1.0, 0.0),
                direct: true,
            }
        );
    }

    #[test]
    fn every_elementary_surface_round_trips_through_its_report() {
        let cases = [
            SurfaceSpec::Cylinder {
                origin: Vector3::new(0.0, 0.0, 0.0),
                axis: Vector3::new(0.0, 0.0, 1.0),
                x_dir: Vector3::new(1.0, 0.0, 0.0),
                radius: 4.0,
                direct: true,
            },
            SurfaceSpec::Sphere {
                center: Vector3::new(0.0, 0.0, 0.0),
                axis: Vector3::new(0.0, 0.0, 1.0),
                x_dir: Vector3::new(1.0, 0.0, 0.0),
                radius: 2.0,
                direct: false,
            },
            SurfaceSpec::Cone {
                origin: Vector3::new(0.0, 0.0, 0.0),
                axis: Vector3::new(0.0, 0.0, 1.0),
                x_dir: Vector3::new(1.0, 0.0, 0.0),
                radius: 1.0,
                semi_angle: 0.5,
                direct: true,
            },
            SurfaceSpec::Torus {
                center: Vector3::new(0.0, 0.0, 0.0),
                axis: Vector3::new(0.0, 0.0, 1.0),
                x_dir: Vector3::new(1.0, 0.0, 0.0),
                major_radius: 5.0,
                minor_radius: 1.0,
                direct: true,
            },
        ];
        for spec in cases {
            let data = surface_data_of(&spec);
            let parsed = surface_spec(&surface_to_json(Some(data))).expect("a spec");
            assert_eq!(parsed, spec);
        }
    }

    #[test]
    fn an_unrebuildable_surface_is_refused_with_a_reason() {
        let other = json!({ "type": "other", "typeId": "Part::GeomBSplineSurface" });
        let error = surface_spec(&other).expect_err("an `other` surface cannot be rebuilt");
        assert!(error.contains("cannot be rebuilt"), "{error}");

        let unknown = json!({ "type": "blob" });
        let error = surface_spec(&unknown).expect_err("an unknown type is refused");
        assert!(error.contains("unknown surface type"), "{error}");

        let missing = json!({ "origin": [0.0, 0.0, 0.0] });
        let error = surface_spec(&missing).expect_err("a surface without a type is refused");
        assert!(error.contains("`type`"), "{error}");

        let empty = json!({ "type": "cylinder", "origin": [0.0, 0.0, 0.0] });
        let error = surface_spec(&empty).expect_err("a missing field is refused");
        assert!(error.contains("`axis`"), "{error}");
    }

    #[test]
    fn the_surface_answer_can_be_handed_back_whole() {
        let wrapped = json!({
            "surface": {
                "type": "plane",
                "origin": [0.0, 0.0, 0.0],
                "xDir": [1.0, 0.0, 0.0],
                "yDir": [0.0, 1.0, 0.0],
                "normal": [0.0, 0.0, 1.0],
            }
        });
        let parsed = surface_spec(&wrapped).expect("the wrapper unwraps");
        assert!(matches!(parsed, SurfaceSpec::Plane { direct: true, .. }));
    }

    /// The [`SurfaceData`] an equivalent surface reports, for the round-trip test.
    fn surface_data_of(spec: &SurfaceSpec) -> SurfaceData {
        match spec {
            SurfaceSpec::Plane {
                origin,
                normal,
                x_dir,
                direct,
            } => SurfaceData::Plane {
                origin: *origin,
                x_dir: *x_dir,
                y_dir: plane_y_dir(normal, x_dir, *direct),
                normal: *normal,
            },
            SurfaceSpec::Cylinder {
                origin,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceData::Cylinder {
                origin: *origin,
                axis: *axis,
                x_dir: *x_dir,
                radius: *radius,
                direct: *direct,
            },
            SurfaceSpec::Sphere {
                center,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceData::Sphere {
                center: *center,
                axis: *axis,
                x_dir: *x_dir,
                radius: *radius,
                direct: *direct,
            },
            SurfaceSpec::Cone {
                origin,
                axis,
                x_dir,
                radius,
                semi_angle,
                direct,
            } => SurfaceData::Cone {
                origin: *origin,
                axis: *axis,
                x_dir: *x_dir,
                radius: *radius,
                semi_angle: *semi_angle,
                direct: *direct,
            },
            SurfaceSpec::Torus {
                center,
                axis,
                x_dir,
                major_radius,
                minor_radius,
                direct,
            } => SurfaceData::Torus {
                center: *center,
                axis: *axis,
                x_dir: *x_dir,
                major_radius: *major_radius,
                minor_radius: *minor_radius,
                direct: *direct,
            },
        }
    }

    /// The in-plane `v` direction a direct or indirect frame reports.
    fn plane_y_dir(normal: &Vector3, x_dir: &Vector3, direct: bool) -> Vector3 {
        if direct {
            normal.cross(x_dir)
        } else {
            x_dir.cross(normal)
        }
    }
}
