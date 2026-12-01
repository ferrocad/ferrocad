//! Dress-up verbs: fillet and chamfer over shape handles.
//!
//! The logic lives in [`crate::geometry`] (`fillet`, `chamfer`, `fillet_variable`), which
//! is also what `ferrocad_part_py`'s native `Shape.makeFillet`/`Shape.makeChamfer` call.
//! One implementation behind both the doorway and the desktop binding.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use ferrocad_geom::Shape;
use serde_json::Value;

use crate::geometry::{
    backend, chamfer, fillet, fillet_variable, handle_id, handle_of_shape, number, shape_by_id,
    shape_list,
};
use crate::schema::SHAPE;

/// A distance or radius that must be strictly positive.
fn positive(value: f64, what: &str) -> Result<f64, String> {
    if value > 0.0 {
        Ok(value)
    } else {
        Err(format!("{what} must be positive"))
    }
}

/// The edge handles a request names, refused when empty.
fn edges(request: &Value) -> Result<Vec<Shape>, String> {
    let edges = shape_list(request, "edges")?;
    if edges.is_empty() {
        return Err("the edge list is empty".to_string());
    }
    Ok(edges)
}

fn make_fillet(request: &Value) -> Result<Value, String> {
    let kernel = backend()?;
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let edges = edges(request)?;
    let radius = positive(number(request, "radius")?, "the fillet radius")?;
    let filleted = match request.get("radius2").and_then(Value::as_f64) {
        Some(end) => {
            let end = positive(end, "the second fillet radius")?;
            fillet_variable(kernel.as_ref(), &shape, &edges, radius, end)
                .map_err(|error| format!("makeFillet failed: {error}"))?
        }
        None => fillet(kernel.as_ref(), &shape, &edges, radius)
            .map_err(|error| format!("makeFillet failed: {error}"))?
            .shape,
    };
    Ok(handle_of_shape(filleted))
}

fn make_chamfer(request: &Value) -> Result<Value, String> {
    let kernel = backend()?;
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let edges = edges(request)?;
    let distance = positive(number(request, "distance")?, "the chamfer distance")?;
    let second = match request.get("distance2").and_then(Value::as_f64) {
        Some(second) => Some(positive(second, "the second chamfer distance")?),
        None => None,
    };
    let bevelled = chamfer(kernel.as_ref(), &shape, &edges, distance, second)
        .map_err(|error| format!("makeChamfer failed: {error}"))?;
    Ok(handle_of_shape(bevelled.shape))
}

verb_group! {
    "makeFillet": "Round edges of a shape and park the result.", writes: false,
    args: [
        SHAPE,
        arg("radius", Kind::Number, true, None, "the constant radius, or the start of a variable one"),
        arg("edges", Kind::Array, true, None, "the edge handles to round"),
        arg("radius2", Kind::Number, false, None, "the end of a variable-radius fillet"),
    ],
    result: "{shape}",
    handler: make_fillet,

    "makeChamfer": "Bevel edges of a shape and park the result.", writes: false,
    args: [
        SHAPE,
        arg("distance", Kind::Number, true, None, "the first chamfer distance"),
        arg("edges", Kind::Array, true, None, "the edge handles to bevel"),
        arg("distance2", Kind::Number, false, None, "the second distance of an asymmetric chamfer"),
    ],
    result: "{shape}",
    handler: make_chamfer,
}
