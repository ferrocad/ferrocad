//! Moving a shape: by a vector, an axis angle, a scale, a mirror, or a whole placement.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_types::{Matrix4, Vector3};
use serde_json::Value;

use crate::geometry::{backend, handle_id, handle_of_shape, number, shape_by_id, vector};
use crate::schema::SHAPE;
use ferrocad_doc_api::verb_group;

/// The matrix of a uniform scale by `factor` about `center`.
fn scale_matrix(factor: f64, center: Vector3) -> Matrix4 {
    let mut scale = Matrix4::identity().m;
    scale[0] = factor;
    scale[5] = factor;
    scale[10] = factor;
    Matrix4::translation(center.x, center.y, center.z)
        .mul(&Matrix4::from_values(scale))
        .mul(&Matrix4::translation(-center.x, -center.y, -center.z))
}

/// The matrix of a reflection about the plane through `base` with unit normal `normal`.
fn mirror_matrix(normal: Vector3, base: Vector3) -> Matrix4 {
    let n = normal.normalize();
    let mut reflection = Matrix4::identity().m;
    reflection[0] -= 2.0 * n.x * n.x;
    reflection[1] -= 2.0 * n.x * n.y;
    reflection[2] -= 2.0 * n.x * n.z;
    reflection[4] -= 2.0 * n.y * n.x;
    reflection[5] -= 2.0 * n.y * n.y;
    reflection[6] -= 2.0 * n.y * n.z;
    reflection[8] -= 2.0 * n.z * n.x;
    reflection[9] -= 2.0 * n.z * n.y;
    reflection[10] -= 2.0 * n.z * n.z;
    Matrix4::translation(base.x, base.y, base.z)
        .mul(&Matrix4::from_values(reflection))
        .mul(&Matrix4::translation(-base.x, -base.y, -base.z))
}

/// The shape a matrix produced: its geometry is final, so it starts at the identity
/// placement (like a boolean's result) rather than inheriting the input's location.
fn transformed(shape: &ferrocad_geom::Shape, matrix: &Matrix4, verb: &str) -> Result<Value, String> {
    let result = backend()?
        .transform_geometry(shape, matrix, true)
        .map_err(|error| format!("{verb} failed: {error}"))?;
    Ok(handle_of_shape(result))
}

fn scale(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let factor = number(request, "factor")?;
    if !(factor > 0.0) || !factor.is_finite() {
        return Err("scale needs a positive factor".to_string());
    }
    let center = request
        .get("center")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    transformed(&shape, &scale_matrix(factor, center), "scale")
}

fn mirror(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let normal = request
        .get("normal")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `normal`".to_string())?;
    if normal.is_null() {
        return Err("mirror needs a non-zero normal".to_string());
    }
    let base = request
        .get("base")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    transformed(&shape, &mirror_matrix(normal, base), "mirror")
}

verb_group! {
    "translate": "Move a shape by a vector and park the result.", writes: false,
    args: [ SHAPE, arg("vector", Kind::Vector, true, None, "the offset") ],
    result: "{shape}",
    handler: crate::geometry::translate,

    "rotate": "Rotate a shape about an axis and park the result.", writes: false,
    args: [
        SHAPE,
        arg("axis", Kind::Vector, true, None, "the rotation axis"),
        arg("angle", Kind::Number, true, None, "the angle in degrees"),
        arg(
            "center",
            Kind::Vector,
            false,
            Some("[0,0,0]"),
            "the point the axis passes through",
        ),
    ],
    result: "{shape}",
    handler: crate::geometry::rotate,

    "setPlacement": "Place a shape by a whole placement and park the result.", writes: false,
    args: [
        SHAPE,
        arg(
            "placement",
            Kind::Value,
            true,
            None,
            "a {$: placement, base, rotation} value",
        ),
    ],
    result: "{shape}",
    handler: crate::placement::set_placement,

    "scale": "Scale a shape about a point and park the result.", writes: false,
    args: [
        SHAPE,
        arg("factor", Kind::Number, true, None, "the uniform scale factor"),
        arg("center", Kind::Vector, false, Some("[0,0,0]"), "the point held fixed"),
    ],
    result: "{shape}",
    handler: scale,

    "mirror": "Mirror a shape about a plane and park the result.", writes: false,
    args: [
        SHAPE,
        arg("normal", Kind::Vector, true, None, "the mirror plane's normal"),
        arg("base", Kind::Vector, false, Some("[0,0,0]"), "a point in the mirror plane"),
    ],
    result: "{shape}",
    handler: mirror,
}
