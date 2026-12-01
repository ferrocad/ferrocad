//! Mass moments and tolerances: the measures beyond `massProperties`.
//!
//! These are the value answers a shared `Part` class needs from a shape handle:
//! the inertia tensor, its principal decomposition, the static moments, and the
//! tolerance band queries. Nothing here mutates the kernel shape — `fixTolerance`
//! and `limitTolerance` would, and a handle is shared, so they stay out of the
//! doorway.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use ferrocad_geom::ToleranceKind;
use serde_json::Value;

use crate::geometry::{handle_of, number, with_shape};
use crate::schema::SHAPE;

/// The `ToleranceKind` a `kind` string names.
///
/// Upstream selects sub-shapes with a `Part.Shape` subclass, so this accepts the
/// FreeCAD class names in any case: `Shape`/`All` (every vertex, edge and face),
/// `Vertex`, `Edge`, `Face`, `Wire`, `Shell` and `Solid`. `Compound` and
/// `CompSolid` map to `All`, matching the fixer, which treats an aggregate as
/// "all". The default is `Shape`.
fn tolerance_kind(request: &Value) -> Result<ToleranceKind, String> {
    let name = request.get("kind").and_then(Value::as_str).unwrap_or("Shape");
    Ok(match name.to_ascii_lowercase().as_str() {
        "shape" | "all" | "compound" | "compsolid" => ToleranceKind::All,
        "vertex" | "vertices" => ToleranceKind::Vertex,
        "edge" | "edges" => ToleranceKind::Edge,
        "face" | "faces" => ToleranceKind::Face,
        "wire" | "wires" => ToleranceKind::Wire,
        "shell" | "shells" => ToleranceKind::Shell,
        "solid" | "solids" => ToleranceKind::Solid,
        other => {
            return Err(format!(
                "`kind` is {other:?}; expected Shape, Vertex, Edge, Face, Wire, Shell or Solid"
            ));
        }
    })
}

/// The 4x4 inertia matrix, row-major (the 3x3 tensor in the top-left).
fn inertia_matrix(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(serde_json::json!({
            "matrix": backend.inertia_matrix(shape).map(|matrix| matrix.m),
        }))
    })
}

/// The principal moments, axes and radii of gyration.
fn principal_properties(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(serde_json::json!({
            "principalProperties": backend.principal_properties(shape).map(|properties| {
                let (first, second, third) = properties.axes;
                let (x, y, z) = properties.moments;
                let (rx, ry, rz) = properties.radius_of_gyration;
                serde_json::json!({
                    "symmetryAxis": properties.symmetry_axis,
                    "symmetryPoint": properties.symmetry_point,
                    "moments": [x, y, z],
                    "axes": [
                        [first.x, first.y, first.z],
                        [second.x, second.y, second.z],
                        [third.x, third.y, third.z],
                    ],
                    "radiusOfGyration": [rx, ry, rz],
                })
            }),
        }))
    })
}

/// The first moments of volume `(lx, ly, lz)`.
fn static_moments(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        Ok(serde_json::json!({ "staticMoments": backend.static_moments(shape) }))
    })
}

/// The average (`mode == 0`), maximum (`mode > 0`) or minimum (`mode < 0`)
/// tolerance over a shape's sub-shapes.
fn global_tolerance(request: &Value) -> Result<Value, String> {
    let mode = request.get("mode").and_then(Value::as_i64).unwrap_or(0) as i32;
    with_shape(request, |backend, shape| {
        let tolerance = backend
            .global_tolerance(shape, mode)
            .map_err(|error| format!("globalTolerance failed: {error}"))?;
        Ok(serde_json::json!({ "tolerance": tolerance }))
    })
}

/// The sub-shapes whose tolerance lies within `[minimum, maximum]`.
fn tolerance_in(request: &Value) -> Result<Value, String> {
    let minimum = number(request, "minimum")?;
    let maximum = number(request, "maximum")?;
    let kind = tolerance_kind(request)?;
    with_shape(request, |backend, shape| {
        let shapes = backend
            .tolerance_in(shape, minimum, maximum, kind)
            .map_err(|error| format!("toleranceIn failed: {error}"))?;
        let handles: Vec<Value> = shapes.into_iter().map(handle_of).collect();
        Ok(serde_json::json!({ "shapes": handles }))
    })
}

/// The sub-shapes whose tolerance is greater than `value`.
fn tolerance_over(request: &Value) -> Result<Value, String> {
    let value = number(request, "value")?;
    let kind = tolerance_kind(request)?;
    with_shape(request, |backend, shape| {
        let shapes = backend
            .tolerance_over(shape, value, kind)
            .map_err(|error| format!("toleranceOver failed: {error}"))?;
        let handles: Vec<Value> = shapes.into_iter().map(handle_of).collect();
        Ok(serde_json::json!({ "shapes": handles }))
    })
}

verb_group! {
    "inertiaMatrix": "Read a shape's 4x4 inertia matrix, row-major.", writes: false,
    args: [ SHAPE ],
    result: "{matrix: [16 numbers]|null}",
    handler: inertia_matrix,

    "principalProperties": "Read a shape's principal moments, axes and radii of gyration.",
    writes: false,
    args: [ SHAPE ],
    result: "{principalProperties: {symmetryAxis, symmetryPoint, moments, axes, radiusOfGyration}|null}",
    handler: principal_properties,

    "staticMoments": "Read a shape's first moments of volume.", writes: false,
    args: [ SHAPE ],
    result: "{staticMoments: [x, y, z]|null}",
    handler: static_moments,

    "globalTolerance": "Read the average, maximum or minimum tolerance over a shape's sub-shapes.",
    writes: false,
    args: [
        SHAPE,
        arg("mode", Kind::Number, false, Some("0"), "0 average, above 0 maximum, below 0 minimum"),
    ],
    result: "{tolerance: number}",
    handler: global_tolerance,

    "toleranceIn": "List the sub-shapes whose tolerance lies within a band.", writes: false,
    args: [
        SHAPE,
        arg("minimum", Kind::Number, true, None, "the lower tolerance bound"),
        arg("maximum", Kind::Number, true, None, "the upper tolerance bound"),
        arg("kind", Kind::String, false, Some("Shape"), "Shape, Vertex, Edge, Face, Wire, Shell or Solid"),
    ],
    result: "{shapes}",
    handler: tolerance_in,

    "toleranceOver": "List the sub-shapes whose tolerance exceeds a value.", writes: false,
    args: [
        SHAPE,
        arg("value", Kind::Number, true, None, "the tolerance to exceed"),
        arg("kind", Kind::String, false, Some("Shape"), "Shape, Vertex, Edge, Face, Wire, Shell or Solid"),
    ],
    result: "{shapes}",
    handler: tolerance_over,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::handle;

    fn setup() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            crate::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()))
        });
    }

    /// A 60 x 40 x 5 box's shape handle (mass 12000, centre `[30, 20, 2.5]`).
    fn box_shape() -> Value {
        crate::geometry::make_box(&json!({
            "length": 60.0,
            "width": 40.0,
            "height": 5.0,
        }))
        .expect("a box")
        .get("shape")
        .cloned()
        .expect("a shape handle")
    }

    fn call(name: &str, request: Value) -> Value {
        handle(name, &request)
            .unwrap_or_else(|| panic!("the massprops group serves {name}"))
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{actual} is not {expected} +/- {tolerance}"
        );
    }

    #[test]
    fn the_inertia_matrix_is_a_row_major_four_by_four() {
        setup();
        let answer = call("inertiaMatrix", json!({ "shape": box_shape() }));
        let matrix = answer["matrix"]
            .as_array()
            .expect("the box has an inertia matrix");
        assert_eq!(matrix.len(), 16);
        let value = |index: usize| matrix[index].as_f64().expect("a number");

        // The last row and column are the identity's: no translation.
        for index in [3, 7, 11, 12, 13, 14] {
            close(value(index), 0.0, 1e-9);
        }
        close(value(15), 1.0, 1e-12);

        // A symmetric tensor with a positive diagonal, ordered by the box's extents.
        for row in 0..3 {
            for column in 0..3 {
                close(value(row * 4 + column), value(column * 4 + row), 1e-6);
            }
        }
        assert!(value(0) > 0.0 && value(5) > value(0) && value(10) > value(5));
    }

    #[test]
    fn principal_properties_report_the_box_axes_and_gyration() {
        setup();
        let answer = call("principalProperties", json!({ "shape": box_shape() }));
        let properties = &answer["principalProperties"];
        assert!(properties.is_object(), "the box has principal properties");

        let moments = properties["moments"]
            .as_array()
            .expect("three principal moments");
        assert_eq!(moments.len(), 3);
        let moment = |index: usize| moments[index].as_f64().expect("a number");
        // The three distinct moments of a 60 x 40 x 5 box about its centre, in
        // whichever order the kernel reports them.
        let mut values = [moment(0), moment(1), moment(2)];
        values.sort_by(|a, b| b.partial_cmp(a).expect("finite moments"));
        let expected = [5_200_000.0, 3_625_000.0, 1_625_000.0];
        for (actual, expected) in values.iter().zip(expected) {
            close(*actual, expected, 1e-6);
        }

        // `RadiusOfGyration` is `sqrt(moment / mass)` for the 12000-unit box.
        let radii = properties["radiusOfGyration"]
            .as_array()
            .expect("three radii of gyration");
        for index in 0..3 {
            close(radii[index].as_f64().unwrap(), (moment(index) / 12000.0).sqrt(), 1e-6);
        }

        let axes = properties["axes"].as_array().expect("three axes");
        assert_eq!(axes.len(), 3);
        for axis in axes {
            assert_eq!(axis.as_array().map(Vec::len), Some(3));
        }
    }

    #[test]
    fn static_moments_are_the_mass_times_the_centre() {
        setup();
        let answer = call("staticMoments", json!({ "shape": box_shape() }));
        let moments = answer["staticMoments"]
            .as_array()
            .expect("three static moments");
        // volume 12000 x centre [30, 20, 2.5].
        close(moments[0].as_f64().unwrap(), 360_000.0, 1e-6);
        close(moments[1].as_f64().unwrap(), 240_000.0, 1e-6);
        close(moments[2].as_f64().unwrap(), 30_000.0, 1e-6);
    }

    #[test]
    fn global_tolerance_orders_the_average_between_the_extremes() {
        setup();
        let shape = box_shape();
        let tolerance = |mode: i64| {
            call("globalTolerance", json!({ "shape": shape, "mode": mode }))["tolerance"]
                .as_f64()
                .expect("a tolerance")
        };
        let average = tolerance(0);
        let maximum = tolerance(1);
        let minimum = tolerance(-1);
        assert!(average > 0.0 && average < 1e-5, "average {average}");
        assert!(minimum <= average && average <= maximum);
    }

    #[test]
    fn tolerance_queries_park_the_matching_sub_shapes() {
        setup();
        let shape = box_shape();

        // Every sub-shape's default tolerance is 1e-7, so a wide band is not empty.
        let band = call(
            "toleranceIn",
            json!({ "shape": shape, "minimum": 0.0, "maximum": 1e-6 }),
        );
        assert!(!band["shapes"].as_array().expect("handles").is_empty());

        // `kind` selects the sub-shape class: a box has six faces.
        let faces = call(
            "toleranceIn",
            json!({ "shape": shape, "minimum": 0.0, "maximum": 1e-6, "kind": "Face" }),
        );
        assert_eq!(faces["shapes"].as_array().map(Vec::len), Some(6));

        // Nothing has a tolerance anywhere near a kilometre.
        let over = call(
            "toleranceOver",
            json!({ "shape": shape, "value": 1000.0 }),
        );
        assert!(over["shapes"].as_array().expect("handles").is_empty());
    }
}
