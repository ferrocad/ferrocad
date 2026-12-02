//! Solids, shells, lofts and the shape-level builders that compose them.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use ferrocad_types::Vector3;
use serde_json::Value;

use crate::geometry::{
    backend, handle_id, handle_of_shape, number, shape_by_id, shape_list, vector,
};
use crate::schema::SHAPE;

fn make_vertex(request: &Value) -> Result<Value, String> {
    let point = request
        .get("point")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `point`".to_string())?;
    let shape = backend()?
        .make_vertex(point)
        .map_err(|error| format!("makeVertex failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_solid(request: &Value) -> Result<Value, String> {
    let shell = shape_by_id(handle_id(request, "shell")?)?;
    let shape = backend()?
        .make_solid(&shell)
        .map_err(|error| format!("makeSolid failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_shell(request: &Value) -> Result<Value, String> {
    let faces = shape_list(request, "faces")?;
    let shape = backend()?
        .make_shell(&faces)
        .map_err(|error| format!("makeShell failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_comp_solid(request: &Value) -> Result<Value, String> {
    let solids = shape_list(request, "solids")?;
    let shape = backend()?
        .make_comp_solid(&solids)
        .map_err(|error| format!("makeCompSolid failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_loft(request: &Value) -> Result<Value, String> {
    let wires = shape_list(request, "wires")?;
    let solid = request
        .get("solid")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let shape = backend()?
        .make_loft(&wires, solid)
        .map_err(|error| format!("makeLoft failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_ruled_surface(request: &Value) -> Result<Value, String> {
    let first = shape_by_id(handle_id(request, "first")?)?;
    let second = shape_by_id(handle_id(request, "second")?)?;
    let shape = backend()?
        .make_ruled_surface(&first, &second)
        .map_err(|error| format!("makeRuledSurface failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_pipe(request: &Value) -> Result<Value, String> {
    let spine = shape_by_id(handle_id(request, "spine")?)?;
    let profile = shape_by_id(handle_id(request, "profile")?)?;
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let shape = backend()?
        .make_pipe(&spine, &profile, tolerance)
        .map_err(|error| format!("makePipe failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_revolution(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let center = request
        .get("center")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 0.0));
    let axis = request
        .get("axis")
        .map(vector)
        .transpose()?
        .unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    let angle = request.get("angle").and_then(Value::as_f64).unwrap_or(360.0);
    // The doorway speaks degrees (as `rotate` does); the kernel's `MakeRevol` wants
    // radians.
    let revolved = backend()?
        .revolve(&shape, center, axis, angle.to_radians())
        .map_err(|error| format!("makeRevolution failed: {error}"))?;
    Ok(handle_of_shape(revolved))
}

fn extrude(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let sweep = request
        .get("vector")
        .map(vector)
        .transpose()?
        .ok_or_else(|| "request has no `vector`".to_string())?;
    let extruded = backend()?
        .extrude(&shape, sweep)
        .map_err(|error| format!("extrude failed: {error}"))?;
    Ok(handle_of_shape(extruded))
}

fn make_filled_face(request: &Value) -> Result<Value, String> {
    let edges = shape_list(request, "edges")?;
    let shape = backend()?
        .make_filled_face(&edges)
        .map_err(|error| format!("makeFilledFace failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_offset(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let distance = number(request, "distance")?;
    let join = request
        .get("join")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;
    let offset = backend()?
        .make_offset(&shape, distance, join)
        .map_err(|error| format!("makeOffset failed: {error}"))?;
    Ok(handle_of_shape(offset))
}

fn make_thickness(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let closing = if request.get("closingFaces").is_some() {
        shape_list(request, "closingFaces")?
    } else {
        Vec::new()
    };
    let thickness = number(request, "thickness")?;
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let result = backend()?
        .make_thickness(&shape, &closing, thickness, tolerance)
        .map_err(|error| format!("makeThickness failed: {error}"))?;
    Ok(handle_of_shape(result))
}

fn sew(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(1e-7);
    let sewn = backend()?
        .sew(&shape, tolerance)
        .map_err(|error| format!("sew failed: {error}"))?;
    Ok(handle_of_shape(sewn))
}

fn connect_edges_to_wires(request: &Value) -> Result<Value, String> {
    let shape = shape_by_id(handle_id(request, "shape")?)?;
    let shared = request
        .get("shared")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tolerance = request
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(1e-7);
    let wires = backend()?
        .connect_edges_to_wires(&shape, shared, tolerance)
        .map_err(|error| format!("connectEdgesToWires failed: {error}"))?;
    Ok(handle_of_shape(wires))
}

verb_group! {
    "makeVertex": "Build a vertex at a point and park it.", writes: false,
    args: [ arg("point", Kind::Vector, true, None, "the point") ],
    result: "{shape}",
    handler: make_vertex,

    "makeSolid": "Turn one closed shell into a solid and park it.", writes: false,
    args: [ arg("shell", Kind::Handle, true, None, "the shell handle") ],
    result: "{shape}",
    handler: make_solid,

    "makeShell": "Sew faces into a shell and park it.", writes: false,
    args: [ arg("faces", Kind::Array, true, None, "face handles to sew") ],
    result: "{shape}",
    handler: make_shell,

    "makeCompSolid": "Join solids into one compound solid and park it.", writes: false,
    args: [ arg("solids", Kind::Array, true, None, "solid handles to join") ],
    result: "{shape}",
    handler: make_comp_solid,

    "makeLoft": "Loft through wires and park the result.", writes: false,
    args: [
        arg("wires", Kind::Array, true, None, "section wire handles, in order"),
        arg("solid", Kind::Boolean, false, Some("false"), "close the ends into a solid"),
    ],
    result: "{shape}",
    handler: make_loft,

    "makeRuledSurface": "Build a ruled surface between two shapes.", writes: false,
    args: [
        arg("first", Kind::Handle, true, None, "the first curve or wire"),
        arg("second", Kind::Handle, true, None, "the second curve or wire"),
    ],
    result: "{shape}",
    handler: make_ruled_surface,

    "makePipe": "Sweep a profile along a spine and park the result.", writes: false,
    args: [
        arg("spine", Kind::Handle, true, None, "the spine wire"),
        arg("profile", Kind::Handle, true, None, "the profile shape"),
        arg("tolerance", Kind::Number, false, Some("0"), "the sweep tolerance"),
    ],
    result: "{shape}",
    handler: make_pipe,

    "makeFilledFace": "Fill the boundary edges with a face.", writes: false,
    args: [ arg("edges", Kind::Array, true, None, "boundary edge handles") ],
    result: "{shape}",
    handler: make_filled_face,

    "makeRevolution": "Revolve a shape about an axis and park the result.", writes: false,
    args: [
        SHAPE,
        arg("center", Kind::Vector, false, Some("[0,0,0]"), "a point the axis passes through"),
        arg("axis", Kind::Vector, false, Some("[0,0,1]"), "the rotation axis"),
        arg("angle", Kind::Number, false, Some("360"), "the sweep angle in degrees"),
    ],
    result: "{shape}",
    handler: make_revolution,

    "makeOffset": "Offset a shape's faces by a distance and park the result.", writes: false,
    args: [
        SHAPE,
        arg("distance", Kind::Number, true, None, "the offset distance"),
        arg("join", Kind::Number, false, Some("0"), "the join kind (0 arc, 1 intersection, 2 boundary)"),
    ],
    result: "{shape}",
    handler: make_offset,

    "makeThickness": "Hollow a solid to a wall thickness and park the result.", writes: false,
    args: [
        SHAPE,
        arg("thickness", Kind::Number, true, None, "the wall thickness"),
        arg("closingFaces", Kind::Array, false, Some("[]"), "faces to leave open"),
        arg("tolerance", Kind::Number, false, Some("0"), "the tolerance"),
    ],
    result: "{shape}",
    handler: make_thickness,

    "makeThread": "Build a thread solid and park it.", writes: false,
    args: [
        arg("pitch", Kind::Number, true, None, "the thread pitch"),
        arg("depth", Kind::Number, true, None, "the thread depth"),
        arg("height", Kind::Number, true, None, "the thread height"),
        arg("radius", Kind::Number, true, None, "the cylinder radius"),
    ],
    result: "{shape}",
    handler: crate::geometry::make_thread,

    "sew": "Sew a shape's faces together within a tolerance.", writes: false,
    args: [
        SHAPE,
        arg("tolerance", Kind::Number, false, Some("1e-7"), "the sewing tolerance"),
    ],
    result: "{shape}",
    handler: sew,

    "connectEdgesToWires": "Connect a shape's edges into wires.", writes: false,
    args: [
        SHAPE,
        arg("shared", Kind::Boolean, false, Some("false"), "let adjacent wires share vertices"),
        arg("tolerance", Kind::Number, false, Some("1e-7"), "the connection tolerance"),
    ],
    result: "{shape}",
    handler: connect_edges_to_wires,

    "extrude": "Sweep a shape along a vector and park the result.", writes: false,
    args: [
        SHAPE,
        arg("vector", Kind::Vector, true, None, "the sweep vector"),
    ],
    result: "{shape}",
    handler: extrude,

    "makeShapeFromMesh": "Build triangular faces from a mesh and park the result.", writes: false,
    args: [
        arg("points", Kind::Array, true, None, "the mesh points"),
        arg("facets", Kind::Array, true, None, "the triangles, as index triples"),
        arg("tolerance", Kind::Number, false, Some("1e-6"), "the sewing tolerance"),
        arg("sew", Kind::Boolean, false, Some("true"), "sew the faces together"),
    ],
    result: "{shape}",
    handler: crate::geometry::make_shape_from_mesh,

    "makeEvolved": "Sweep a profile along a spine and park the result.", writes: false,
    args: [
        SHAPE,
        arg("profile", Kind::Handle, true, None, "the profile wire"),
        arg("join", Kind::Number, false, Some("0"), "the join kind (0 arc, 1 tangent, 2 intersection)"),
        arg("axeProf", Kind::Boolean, false, Some("true"), "keep the profile's own axis"),
        arg("solid", Kind::Boolean, false, Some("false"), "close the ends into a solid"),
        arg("profOnSpine", Kind::Boolean, false, Some("false"), "the profile lies on the spine"),
        arg("tolerance", Kind::Number, false, Some("1e-7"), "the tolerance"),
    ],
    result: "{shape}",
    handler: crate::geometry::make_evolved,
}
