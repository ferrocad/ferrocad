//! Faces built from a surface and boundary wires, and the wires a face adds.
//!
//! `makeFaceOnSurface` and `makeFaceOnBand` build a face on an elementary surface
//! (the object `surface` reports, see [`crate::surface::surface_spec`]);
//! `addWireToFace` attaches one more boundary to an existing face, and `makeFaces` /
//! `makeShellFromWires` treat every wire as its own boundary. All five park a shape
//! handle and none writes the document, so a read-only host may serve them.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_doc_api::verb_group;
use serde_json::Value;

use crate::geometry::{backend, handle_id, handle_of_shape, shape_by_id, shape_list, vector_grid};
use crate::schema::SHAPE;
use crate::surface::surface_spec;

/// The `surface` object a request carries, as a kernel-ready spec.
fn requested_surface(request: &Value) -> Result<ferrocad_geom::SurfaceSpec, String> {
    let value = request
        .get("surface")
        .ok_or_else(|| "request has no `surface` object".to_string())?;
    surface_spec(value)
}

/// The boundary wire handles a request carries, empty when it names none.
fn requested_wires(request: &Value) -> Result<Vec<ferrocad_geom::Shape>, String> {
    if request.get("wires").is_some() {
        shape_list(request, "wires")
    } else {
        Ok(Vec::new())
    }
}

fn make_face_on_surface(request: &Value) -> Result<Value, String> {
    let surface = requested_surface(request)?;
    let wires = requested_wires(request)?;
    let shape = backend()?
        .make_face_on_surface(&surface, &wires)
        .map_err(|error| format!("makeFaceOnSurface failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_face_on_band(request: &Value) -> Result<Value, String> {
    let surface = requested_surface(request)?;
    let shape = backend()?
        .make_face_on_band(
            &surface,
            crate::geometry::number(request, "u1")?,
            crate::geometry::number(request, "u2")?,
            crate::geometry::number(request, "v1")?,
            crate::geometry::number(request, "v2")?,
        )
        .map_err(|error| format!("makeFaceOnBand failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn add_wire_to_face(request: &Value) -> Result<Value, String> {
    let face = shape_by_id(handle_id(request, "shape")?)?;
    let wire = shape_by_id(handle_id(request, "wire")?)?;
    let shape = backend()?
        .add_wire_to_face(&face, &wire)
        .map_err(|error| format!("addWireToFace failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_faces(request: &Value) -> Result<Value, String> {
    let wires = shape_list(request, "wires")?;
    let shape = backend()?
        .make_faces(&wires)
        .map_err(|error| format!("makeFaces failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

fn make_shell_from_wires(request: &Value) -> Result<Value, String> {
    let wires = shape_list(request, "wires")?;
    let shape = backend()?
        .make_shell_from_wires(&wires)
        .map_err(|error| format!("makeShellFromWires failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

/// The face of the interpolating B-spline surface through a point grid.
///
/// This is the shared Python `BSplineSurface.toShape` path: the browser has no
/// native `Part.BSplineSurface`, and the desktop's shared class keeps the shape in
/// the document's own backend (native OCCT or the WIT component).
fn bspline_surface_face(request: &Value) -> Result<Value, String> {
    let rows = vector_grid(request, "rows")?;
    if rows.len() < 2 || rows.iter().any(|row| row.len() < 2) {
        return Err("bsplineSurfaceFace needs a grid of at least 2 x 2 points".to_string());
    }
    let shape = backend()?
        .bspline_surface_face(&rows)
        .map_err(|error| format!("bsplineSurfaceFace failed: {error}"))?;
    Ok(handle_of_shape(shape))
}

verb_group! {
    "makeFaceOnSurface": "Build a face on an elementary surface, bounded by wires.",
    writes: false,
    args: [
        arg(
            "surface",
            Kind::Value,
            true,
            None,
            "the object `surface` answered (or its `{\"surface\": …}` wrapper)",
        ),
        arg("wires", Kind::Array, false, Some("[]"), "boundary wire handles; the first is the outer boundary"),
    ],
    result: "{shape}",
    handler: make_face_on_surface,

    "makeFaceOnBand": "Build the face of a surface over a parameter rectangle.",
    writes: false,
    args: [
        arg("surface", Kind::Value, true, None, "the object `surface` answered"),
        arg("u1", Kind::Number, true, None, "the first u parameter"),
        arg("u2", Kind::Number, true, None, "the second u parameter"),
        arg("v1", Kind::Number, true, None, "the first v parameter"),
        arg("v2", Kind::Number, true, None, "the second v parameter"),
    ],
    result: "{shape}",
    handler: make_face_on_band,

    "addWireToFace": "Attach one more boundary wire to a face and park the result.",
    writes: false,
    args: [
        SHAPE,
        arg("wire", Kind::Handle, true, None, "the wire to attach"),
    ],
    result: "{shape}",
    handler: add_wire_to_face,

    "makeFaces": "One planar face per wire, as a parked shape.", writes: false,
    args: [
        arg("wires", Kind::Array, true, None, "one boundary wire per face"),
    ],
    result: "{shape}",
    handler: make_faces,

    "makeShellFromWires": "A shell of one planar face per wire, and park it.", writes: false,
    args: [
        arg("wires", Kind::Array, true, None, "one boundary wire per shell face"),
    ],
    result: "{shape}",
    handler: make_shell_from_wires,

    "bsplineSurfaceFace": "The face of the interpolating B-spline surface through a point grid.",
    writes: false,
    args: [
        arg("rows", Kind::Array, true, None, "row-major grid of [x, y, z] points"),
    ],
    result: "{shape}",
    handler: bspline_surface_face,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{handle, make_face_on_band, make_face_on_surface};

    fn setup() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            crate::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()))
        });
    }

    /// The shape handle a constructor answered.
    fn handle_of(answer: serde_json::Value) -> serde_json::Value {
        answer
            .get("shape")
            .cloned()
            .unwrap_or_else(|| panic!("a constructor answers a shape: {answer}"))
    }

    /// A 10 × 10 × 10 box's shape handle.
    fn box_shape() -> serde_json::Value {
        handle_of(
            crate::geometry::make_box(&json!({ "length": 10.0, "width": 10.0, "height": 10.0 }))
                .expect("a box"),
        )
    }

    /// The faces of a shape, through the elements group.
    fn faces_of(shape: &serde_json::Value) -> Vec<serde_json::Value> {
        let answer = crate::elements::handle("faces", &json!({ "shape": shape }))
            .expect("the elements group serves faces")
            .expect("a box has faces");
        answer
            .get("shapes")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// The outer wire handle of a face, through the reads group.
    fn outer_wire(face: &serde_json::Value) -> serde_json::Value {
        let answer = crate::reads::handle("outerWire", &json!({ "shape": face }))
            .expect("the reads group serves outerWire")
            .expect("a face has an outer wire");
        answer
            .get("wire")
            .cloned()
            .expect("outerWire answers a wire handle")
    }

    /// The `z = 0` plane, as the object `surface` would report for it.
    fn plane_object() -> serde_json::Value {
        json!({
            "type": "plane",
            "origin": [0.0, 0.0, 0.0],
            "xDir": [1.0, 0.0, 0.0],
            "yDir": [0.0, 1.0, 0.0],
            "normal": [0.0, 0.0, 1.0],
        })
    }

    #[test]
    fn a_face_rebuilds_on_the_surface_it_reported() {
        setup();
        let face = faces_of(&box_shape())
            .into_iter()
            .next()
            .expect("a box has a face");
        let described = crate::reads::handle("surface", &json!({ "shape": face }))
            .expect("the reads group serves surface")
            .expect("a box face has a planar surface");

        // Hand the whole `{"surface": …}` answer back, as a script would.
        let rebuilt = make_face_on_surface(&json!({
            "surface": described,
            "wires": [ outer_wire(&face) ],
        }))
        .expect("a face on the reported surface");

        let area = crate::geometry::area(&rebuilt).expect("the rebuilt face's area");
        let area = area["area"].as_f64().expect("a number");
        assert!((area - 100.0).abs() < 1.0e-6, "area was {area}");
    }

    #[test]
    fn a_band_over_a_plane_is_the_rectangle_between_its_parameters() {
        setup();
        let face = make_face_on_band(&json!({
            "surface": plane_object(),
            "u1": -5.0,
            "u2": 5.0,
            "v1": -5.0,
            "v2": 5.0,
        }))
        .expect("a band on a plane");

        let area = crate::geometry::area(&face).expect("the band's area");
        let area = area["area"].as_f64().expect("a number");
        assert!((area - 100.0).abs() < 1.0e-6, "area was {area}");
    }

    #[test]
    fn a_wire_can_be_added_to_a_face_as_a_hole() {
        setup();
        let face = make_face_on_band(&json!({
            "surface": plane_object(),
            "u1": -5.0,
            "u2": 5.0,
            "v1": -5.0,
            "v2": 5.0,
        }))
        .expect("a band on a plane");
        let square = crate::polygon::make_polygon(&json!({
            "points": [
                [-1.0, -1.0, 0.0],
                [1.0, -1.0, 0.0],
                [1.0, 1.0, 0.0],
                [-1.0, 1.0, 0.0],
            ],
            "closed": true,
        }))
        .expect("a square wire");
        // `addWireToFace` attaches the wire as given, so a hole reverses first.
        let hole = crate::shapes::handle("reversed", &square)
            .expect("the shapes group serves reversed")
            .expect("a reversed wire");

        let holed = handle(
            "addWireToFace",
            &json!({ "shape": face["shape"], "wire": hole["shape"] }),
        )
            .expect("the faces group serves addWireToFace")
            .expect("a face with a hole");
        assert_eq!(
            crate::geometry::shape_type(&holed).expect("the face's kind")["shapeType"],
            json!("Face"),
        );

        let wires = crate::elements::handle("wires", &holed)
            .expect("the elements group serves wires")
            .expect("the face's wires");
        assert_eq!(wires["shapes"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn a_box_s_wires_make_faces_and_a_shell() {
        setup();
        let wires: Vec<serde_json::Value> = faces_of(&box_shape())
            .iter()
            .map(outer_wire)
            .collect();
        assert_eq!(wires.len(), 6, "a box has six faces");

        let shell = handle("makeShellFromWires", &json!({ "wires": wires }))
            .expect("the faces group serves makeShellFromWires")
            .expect("a shell from the box's six wires");
        let kind = crate::geometry::shape_type(&shell).expect("the shell's kind");
        assert_eq!(kind["shapeType"], json!("Shell"), "kind was {kind}");
        let area = crate::geometry::area(&shell).expect("the shell's area");
        let area = area["area"].as_f64().expect("a number");
        assert!((area - 600.0).abs() < 1.0e-6, "area was {area}");

        let faces = handle("makeFaces", &json!({ "wires": wires }))
            .expect("the faces group serves makeFaces")
            .expect("faces from the box's six wires");
        assert_eq!(
            crate::geometry::shape_type(&faces).expect("the faces' kind")["shapeType"],
            json!("Compound"),
        );
    }
}
