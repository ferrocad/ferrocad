//! Geometry operations on a single shape: projection, splitting, discretising and
//! the free-edge queries.
//!
//! Every verb here reads a shape handle and either answers numbers or parks the
//! geometry the kernel returned. None of them builds a document object, so a
//! read-only host may serve them.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use ferrocad_geom::{Continuity, ElementKind, ElementRef, GeometryBackend, Shape};
use ferrocad_types::Matrix4;
use serde_json::{Value, json};

use crate::geometry::{
    backend, handle_id, handle_of, handle_of_shape, number, shape_by_id, shape_list, vector,
};
use crate::schema::SHAPE;

/// An optional number argument.
fn optional_number(request: &Value, key: &str, default: f64) -> f64 {
    request.get(key).and_then(Value::as_f64).unwrap_or(default)
}

/// An optional boolean argument.
fn optional_flag(request: &Value, key: &str) -> bool {
    request.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A required array of numbers (`parameters`, `matrix`).
fn number_list(request: &Value, key: &str) -> Result<Vec<f64>, String> {
    request
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("request has no `{key}` array"))?
        .iter()
        .map(|value| {
            value
                .as_f64()
                .ok_or_else(|| format!("`{key}` holds numbers"))
        })
        .collect()
}

fn project(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let tools = shape_list(request, "tools")?;
    let projected = backend()?
        .project(&shape, &tools)
        .map_err(|error| format!("project failed: {error}"))?;
    Ok(handle_of_shape(projected))
}

/// Project `tool` onto the shape, along `direction` or from the viewpoint `focus`.
fn make_projection(
    request: &Value,
    direction_key: &str,
    parallel: bool,
    operation: &str,
) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let tool = shape_by_id(handle_id(request, "tool")?)?;
    let direction = request
        .get(direction_key)
        .map(vector)
        .transpose()?
        .ok_or_else(|| format!("request has no `{direction_key}`"))?;
    let projected = backend()?
        .project_shape(&shape, &tool, direction, parallel)
        .map_err(|error| format!("{operation} failed: {error}"))?;
    Ok(handle_of_shape(projected))
}

fn make_parallel_projection(request: &Value) -> Result<Value, String> {
    make_projection(request, "direction", true, "makeParallelProjection")
}

fn make_perspective_projection(request: &Value) -> Result<Value, String> {
    make_projection(request, "focus", false, "makePerspectiveProjection")
}

fn defeaturing(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let faces = shape_list(request, "faces")?;
    let healed = backend()?
        .defeature(&shape, &faces)
        .map_err(|error| format!("defeaturing failed: {error}"))?;
    Ok(handle_of_shape(healed))
}

fn make_offset_2d(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let offset = backend()?
        .offset_2d(
            &shape,
            number(request, "offset")?,
            optional_number(request, "join", 0.0) as i32,
            optional_flag(request, "fill"),
            optional_flag(request, "openResult"),
            optional_flag(request, "intersection"),
        )
        .map_err(|error| format!("makeOffset2D failed: {error}"))?;
    Ok(handle_of_shape(offset))
}

fn split_edge(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let parameters = number_list(request, "parameters")?;
    let kernel = backend()?;
    let chain = kernel
        .split_edge(&shape, &parameters)
        .map_err(|error| format!("splitEdge failed: {error}"))?;
    // `split_edge` answers the pieces as one wire.
    let pieces: Vec<Shape> = kernel
        .elements(&chain, ElementKind::Edge)
        .into_iter()
        .map(|element| element.shape)
        .collect();
    if pieces.len() > 1 {
        let handles: Vec<Value> = pieces.into_iter().map(handle_of).collect();
        Ok(json!({ "shapes": handles }))
    } else {
        Ok(handle_of_shape(chain))
    }
}

fn remove_internal_wires(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let (cleaned, removed) = backend()?
        .remove_internal_wires(&shape, optional_number(request, "minimumArea", 0.0))
        .map_err(|error| format!("removeInternalWires failed: {error}"))?;
    Ok(json!({ "shape": handle_of(cleaned), "removed": removed }))
}

fn edge_discretize(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let points = backend()?
        .edge_discretize(
            &shape,
            number(request, "mode")? as i32,
            number(request, "value")?,
            // The linear deflection upstream's `Angular` form defaults to.
            optional_number(request, "curvature", 0.1),
            optional_number(request, "minimum", 2.0) as i32,
            // A non-finite bound means "the edge's own range" to the seam.
            optional_number(request, "first", f64::NAN),
            optional_number(request, "last", f64::NAN),
        )
        .map_err(|error| format!("edgeDiscretize failed: {error}"))?;
    let points: Vec<[f64; 3]> = points
        .into_iter()
        .map(|point| [point.x, point.y, point.z])
        .collect();
    Ok(json!({ "points": points }))
}

fn edge_parameter_by_length(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let parameter = backend()?
        .edge_parameter_by_length(
            &shape,
            number(request, "length")?,
            optional_number(request, "tolerance", 0.0),
        )
        .map_err(|error| format!("edgeParameterByLength failed: {error}"))?;
    Ok(json!({ "parameter": parameter }))
}

fn shell_free_edges(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let kernel = backend()?;
    let free = kernel
        .shell_free_edges(&shape)
        .map_err(|error| format!("shellFreeEdges failed: {error}"))?;
    // The seam answers one compound of free edges; the verb lists them.
    let handles: Vec<Value> = kernel
        .elements(&free, ElementKind::Edge)
        .into_iter()
        .map(|element| handle_of(element.shape))
        .collect();
    Ok(json!({ "shapes": handles }))
}

fn general_transform(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let values = number_list(request, "matrix")?;
    let matrix: [f64; 16] = values
        .try_into()
        .map_err(|_| "`matrix` is sixteen numbers, row-major".to_string())?;
    let transformed = backend()?
        .general_transform(&shape, &Matrix4::from_values(matrix))
        .map_err(|error| format!("generalTransform failed: {error}"))?;
    Ok(handle_of_shape(transformed))
}

/// One of `shape`'s sub-elements, by a name like `"Edge1"`.
fn element_ref(
    kernel: &dyn GeometryBackend,
    shape: &Shape,
    request: &Value,
    key: &str,
) -> Result<ElementRef, String> {
    let name = request
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("request has no `{key}` element name"))?;
    let element = kernel
        .resolve(shape, name)
        .ok_or_else(|| format!("continuity failed: no element named {name:?}"))?;
    Ok(ElementRef {
        shape: element,
        name: name.to_string(),
    })
}

/// The kernel's short name for a continuity (`"G1"`, …).
fn continuity_name(continuity: Continuity) -> &'static str {
    match continuity {
        Continuity::C0 => "C0",
        Continuity::G1 => "G1",
        Continuity::C1 => "C1",
        Continuity::G2 => "G2",
        Continuity::C2 => "C2",
    }
}

fn continuity(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let kernel = backend()?;
    let first = element_ref(kernel.as_ref(), &shape, request, "first")?;
    let second = element_ref(kernel.as_ref(), &shape, request, "second")?;
    Ok(json!({
        "continuity": kernel.continuity(&shape, &first, &second).map(continuity_name)
    }))
}

verb_group! {
    "project": "Project tool shapes onto a shape along its normals and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("tools", Kind::Array, true, None, "shape handles to project onto the shape"),
    ],
    result: "{shape}",
    handler: project,

    "makeParallelProjection": "Project a tool onto a shape along a direction and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("tool", Kind::Handle, true, None, "the shape to project"),
        arg("direction", Kind::Vector, true, None, "the projection direction"),
    ],
    result: "{shape}",
    handler: make_parallel_projection,

    "makePerspectiveProjection": "Project a tool onto a shape from a viewpoint and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("tool", Kind::Handle, true, None, "the shape to project"),
        arg("focus", Kind::Vector, true, None, "the viewpoint the projection radiates from"),
    ],
    result: "{shape}",
    handler: make_perspective_projection,

    "defeaturing": "Remove faces from a shape, heal the gap and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("faces", Kind::Array, true, None, "shape handles of the faces to remove"),
    ],
    result: "{shape}",
    handler: defeaturing,

    "makeOffset2D": "Offset a face or wire in its plane and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("offset", Kind::Number, true, None, "the distance to offset, positive or negative"),
        arg("join", Kind::Number, false, Some("0"), "0 = arc, 1 = tangent, 2 = intersection"),
        arg("fill", Kind::Boolean, false, Some("false"), "close the band between the source and its offset"),
        arg("openResult", Kind::Boolean, false, Some("false"), "keep the offset of an open wire open"),
        arg("intersection", Kind::Boolean, false, Some("false"), "offset a compound's children collectively"),
    ],
    result: "{shape}",
    handler: make_offset_2d,

    "splitEdge": "Split an edge at curve parameters and park the resulting chain.",
    writes: false,
    args: [
        SHAPE,
        arg("parameters", Kind::Array, true, None, "curve parameters strictly inside the edge's range"),
    ],
    result: "{shapes} or {shape}",
    handler: split_edge,

    "removeInternalWires": "Remove a shape's holes below a minimum area and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("minimumArea", Kind::Number, false, Some("0"), "the largest hole area to remove"),
    ],
    result: "{shape, removed: boolean}",
    handler: remove_internal_wires,

    "edgeDiscretize": "Sample an edge into points.", writes: false,
    args: [
        SHAPE,
        arg("mode", Kind::Number, true, None, "0 = count, 1 = distance, 2 = deflection, 3 = angular"),
        arg("value", Kind::Number, true, None, "the count, spacing, sagitta or angular step"),
        arg("curvature", Kind::Number, false, Some("0.1"), "the linear deflection of mode 3"),
        arg("minimum", Kind::Number, false, Some("2"), "the least number of points of mode 3"),
        arg("first", Kind::Number, false, None, "the start parameter; the edge's first when absent"),
        arg("last", Kind::Number, false, None, "the end parameter; the edge's last when absent"),
    ],
    result: "{points: [[x, y, z], ...]}",
    handler: edge_discretize,

    "edgeParameterByLength": "The curve parameter a given arc length along an edge.",
    writes: false,
    args: [
        SHAPE,
        arg("length", Kind::Number, true, None, "the arc length from the edge's first parameter"),
        arg("tolerance", Kind::Number, false, Some("0"), "the solver accuracy"),
    ],
    result: "{parameter: number}",
    handler: edge_parameter_by_length,

    "shellFreeEdges": "List a shell's boundary edges as handles.", writes: false,
    args: [ SHAPE ],
    result: "{shapes}",
    handler: shell_free_edges,

    "generalTransform": "Apply an affine 4x4 matrix, shear included, and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("matrix", Kind::Array, true, None, "sixteen numbers, row-major, translation in slots 3, 7, 11"),
    ],
    result: "{shape}",
    handler: general_transform,

    "continuity": "How smoothly two adjacent edges meet.", writes: false,
    args: [
        SHAPE,
        arg("first", Kind::String, true, None, "an element name like \"Edge1\""),
        arg("second", Kind::String, true, None, "an element name like \"Edge2\""),
    ],
    result: "{continuity: string|null}",
    handler: continuity,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::handle;

    fn setup() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| crate::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new())));
    }

    /// The `{"shape": …}` wrapper a constructor answered.
    fn shape_handle(answer: Value) -> Value {
        answer
            .get("shape")
            .cloned()
            .unwrap_or_else(|| panic!("the verb answers a shape: {answer}"))
    }

    /// The handles a list verb answered.
    fn handles(answer: &Value) -> Vec<Value> {
        answer
            .get("shapes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// A 60 × 40 × 5 box's shape handle.
    fn box_shape() -> Value {
        shape_handle(
            crate::geometry::make_box(&json!({
                "length": 60.0,
                "width": 40.0,
                "height": 5.0,
            }))
            .expect("a box"),
        )
    }

    /// The edges of a shape, through the elements group.
    fn edges_of(shape: &Value) -> Vec<Value> {
        handles(
            &crate::elements::handle("edges", &json!({ "shape": shape }))
                .expect("the elements group serves edges")
                .expect("a shape has edges"),
        )
    }

    /// The `z = 0` plane, as the object `surface` reports for it.
    fn plane_object() -> Value {
        json!({
            "type": "plane",
            "origin": [0.0, 0.0, 0.0],
            "xDir": [1.0, 0.0, 0.0],
            "yDir": [0.0, 1.0, 0.0],
            "normal": [0.0, 0.0, 1.0],
        })
    }

    /// The 10 × 10 planar face `makeFaceOnBand` builds in the `z = 0` plane.
    fn band_face() -> Value {
        crate::faces::handle(
            "makeFaceOnBand",
            &json!({
                "surface": plane_object(),
                "u1": -5.0,
                "u2": 5.0,
                "v1": -5.0,
                "v2": 5.0,
            }),
        )
        .expect("the faces group serves makeFaceOnBand")
        .expect("a band on a plane")
    }

    /// A closed 2 × 2 square wire in the plane `z`.
    fn square_wire(z: f64) -> Value {
        shape_handle(
            crate::polygon::make_polygon(&json!({
                "points": [
                    [-1.0, -1.0, z],
                    [1.0, -1.0, z],
                    [1.0, 1.0, z],
                    [-1.0, 1.0, z],
                ],
                "closed": true,
            }))
            .expect("a square wire"),
        )
    }

    #[test]
    fn a_wire_above_a_face_projects_onto_it() {
        setup();
        let face = shape_handle(band_face());
        let wire = square_wire(5.0);

        let projected = handle(
            "project",
            &json!({ "shape": face, "tools": [wire] }),
        )
        .expect("the group serves project")
        .expect("a square above the band projects onto it");

        let edges = edges_of(&shape_handle(projected.clone()));
        assert_eq!(edges.len(), 4, "a projected square has four edges: {projected}");
    }

    #[test]
    fn splitting_an_edge_midway_answers_two_pieces() {
        setup();
        let edge = edges_of(&box_shape())
            .into_iter()
            .next()
            .expect("a box has an edge");
        let range = crate::evaluate::handle("parameterRange", &json!({ "shape": edge }))
            .expect("the evaluate group serves parameterRange")
            .expect("an edge has a parameter range");
        let first = range["range"][0].as_f64().expect("a first parameter");
        let last = range["range"][1].as_f64().expect("a last parameter");
        let middle = (first + last) / 2.0;

        let answer = handle(
            "splitEdge",
            &json!({ "shape": edge, "parameters": [middle] }),
        )
        .expect("the group serves splitEdge")
        .expect("an edge split midway");

        let pieces = handles(&answer);
        assert_eq!(pieces.len(), 2, "one parameter makes two pieces: {answer}");
        assert_eq!(
            crate::geometry::shape_type(&json!({ "shape": pieces[0] }))
                .expect("a piece's kind")["shapeType"],
            json!("Edge"),
        );
    }

    #[test]
    fn an_edge_samples_and_measures_along_its_length() {
        setup();
        let edge = edges_of(&box_shape())
            .into_iter()
            .next()
            .expect("a box has an edge");

        // Mode 0 counts points at uniform arc length.
        let sampled = handle(
            "edgeDiscretize",
            &json!({ "shape": edge, "mode": 0, "value": 4.0 }),
        )
        .expect("the group serves edgeDiscretize")
        .expect("four points on an edge");
        let points = sampled["points"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(points.len(), 4, "a count of four gives four points: {sampled}");
        assert_ne!(points[0], points[3], "the samples span the edge");

        // Two units along the edge is two units from its first point — every box
        // edge is a straight line, so the parameter and the distance agree.
        let parameter = handle(
            "edgeParameterByLength",
            &json!({ "shape": edge, "length": 2.0 }),
        )
        .expect("the group serves edgeParameterByLength")
        .expect("two units along an edge")["parameter"]
            .as_f64()
            .expect("a parameter");
        let range = crate::evaluate::handle("parameterRange", &json!({ "shape": edge }))
            .expect("the evaluate group serves parameterRange")
            .expect("an edge has a parameter range");
        let first = range["range"][0].as_f64().expect("a first parameter");
        let start = crate::evaluate::handle("valueAt", &json!({ "shape": edge, "parameter": first }))
            .expect("the evaluate group serves valueAt")
            .expect("a point at the first parameter")["point"]
            .clone();
        let point = crate::evaluate::handle(
            "valueAt",
            &json!({ "shape": edge, "parameter": parameter }),
        )
        .expect("the evaluate group serves valueAt")
        .expect("a point two units along")["point"]
            .clone();
        let offset = |axis: usize| point[axis].as_f64().unwrap() - start[axis].as_f64().unwrap();
        let distance = (offset(0) * offset(0) + offset(1) * offset(1) + offset(2) * offset(2)).sqrt();
        assert!((distance - 2.0).abs() < 1e-9, "distance was {distance}");
    }

    #[test]
    fn a_general_transform_shears_outside_the_similarity_group() {
        setup();
        let solid = box_shape();
        // Twice as wide in x and translated by 10 along it: a non-uniform scale,
        // which the `gp_Trsf` path could not express.
        let doubled = handle(
            "generalTransform",
            &json!({
                "shape": solid,
                "matrix": [
                    2.0, 0.0, 0.0, 10.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0,
                ],
            }),
        )
        .expect("the group serves generalTransform")
        .expect("a non-uniformly scaled box");
        let volume = crate::geometry::volume(&doubled)
            .expect("the scaled box's volume")["volume"]
            .as_f64()
            .expect("a number");
        assert!((volume - 24_000.0).abs() < 1e-6, "volume was {volume}");
    }

    #[test]
    fn holes_below_the_minimum_area_are_removed_and_a_shell_lists_its_free_edges() {
        setup();

        // A 10 × 10 face with a 2 × 2 hole: 96 units of area.
        let face = shape_handle(band_face());
        let hole = shape_handle(
            crate::shapes::handle("reversed", &json!({ "shape": square_wire(0.0) }))
                .expect("the shapes group serves reversed")
                .expect("a reversed hole"),
        );
        let holed = shape_handle(
            crate::faces::handle(
                "addWireToFace",
                &json!({ "shape": face, "wire": hole }),
            )
            .expect("the faces group serves addWireToFace")
            .expect("a face with a hole"),
        );

        // Nothing is large enough to remove at zero area.
        let kept = handle(
            "removeInternalWires",
            &json!({ "shape": holed, "minimumArea": 0.0 }),
        )
        .expect("the group serves removeInternalWires")
        .expect("a face with its hole kept");
        assert_eq!(kept["removed"], json!(false));

        // A minimum above every hole removes the square.
        let cleaned = handle(
            "removeInternalWires",
            &json!({ "shape": holed, "minimumArea": 1.0e9 }),
        )
        .expect("the group serves removeInternalWires")
        .expect("a face with its hole removed");
        assert_eq!(cleaned["removed"], json!(true));
        let area = crate::geometry::area(&cleaned)
            .expect("the cleaned face's area")["area"]
            .as_f64()
            .expect("a number");
        assert!((area - 100.0).abs() < 1e-6, "area was {area}");

        // A shell of one square face has its four boundary edges free.
        let shell = crate::faces::handle(
            "makeShellFromWires",
            &json!({ "wires": [ square_wire(0.0) ] }),
        )
        .expect("the faces group serves makeShellFromWires")
        .expect("a shell of one face");
        let free = handle("shellFreeEdges", &shell)
            .expect("the group serves shellFreeEdges")
            .expect("a one-face shell has free edges");
        assert_eq!(handles(&free).len(), 4, "a square has four free edges: {free}");
    }
}
