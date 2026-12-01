//! Measuring a shape: volume and mass properties, type and validity, surfaces.

use ferrocad_doc_api::schema::{Kind, arg};
use serde_json::Value;

use crate::schema::SHAPE;
use ferrocad_doc_api::verb_group;

fn vertex_point(request: &Value) -> Result<Value, String> {
    crate::geometry::with_shape(request, |backend, shape| {
        Ok(serde_json::json!({
            "point": backend
                .vertex_point(shape)
                .map(|point| serde_json::json!([point.x, point.y, point.z])),
        }))
    })
}

verb_group! {
    "volume": "Measure a shape's volume and surface area.", writes: false,
    args: [ SHAPE ],
    result: "{volume, area}",
    handler: crate::geometry::volume,

    "massProperties": "Measure a shape's length, area, volume and centre of mass.",
    writes: false,
    args: [ SHAPE ],
    result: "{length, area, volume, centerOfMass}",
    handler: crate::geometry::mass_properties,

    "area": "Measure a shape's surface area.", writes: false,
    args: [ SHAPE ],
    result: "{area}",
    handler: crate::geometry::area,

    "centerOfMass": "Measure a shape's centre of mass.", writes: false,
    args: [ SHAPE ],
    result: "{centerOfMass: [x, y, z]}",
    handler: crate::geometry::center_of_mass,

    "shapeType": "Report a shape's topological kind (Solid, Face, …).", writes: false,
    args: [ SHAPE ],
    result: "{shapeType: string}",
    handler: crate::geometry::shape_type,

    "isValid": "Whether the kernel's validity checks pass for every sub-shape.",
    writes: false,
    args: [ SHAPE ],
    result: "{valid: boolean}",
    handler: crate::geometry::is_valid,

    "isNull": "Whether the handle holds a null shape.", writes: false,
    args: [ SHAPE ],
    result: "{null: boolean}",
    handler: crate::geometry::is_null,

    "surfaceType": "Report the kernel's name for a shape's surface.", writes: false,
    args: [ SHAPE ],
    result: "{surfaceType: string|null}",
    handler: crate::surface::surface_type,

    "surface": "Describe the analytic surface backing a face.", writes: false,
    args: [ SHAPE ],
    result: "{surface: object|null}",
    handler: crate::surface::surface,

    "outerWire": "Park a face's outer boundary wire and answer its handle.",
    writes: false,
    args: [ SHAPE ],
    result: "{wire: handle|null}",
    handler: crate::surface::outer_wire,

    "curveType": "Report the registered type id of an edge's analytic curve.",
    writes: false,
    args: [ SHAPE ],
    result: "{curveType: string}",
    handler: crate::surface::curve_type,

    "curve": "Describe the analytic curve behind an edge.", writes: false,
    args: [ SHAPE ],
    result: "{curve: object}",
    handler: crate::surface::curve,

    "vertexPoint": "Report the point of a vertex shape.", writes: false,
    args: [ SHAPE ],
    result: "{point: [x, y, z]|null}",
    handler: vertex_point,

    "placement": "Report the placement recorded for a handle.", writes: false,
    args: [ SHAPE ],
    result: "{placement: {$: placement, base, rotation}}",
    handler: crate::geometry::placement,

    "boundBox": "Measure a shape's axis-aligned bounds.", writes: false,
    args: [ SHAPE ],
    result: "{boundBox: {min, max, valid}}",
    handler: crate::geometry::bound_box,

    "tessellate": "Mesh a shape and answer its display mesh.", writes: false,
    args: [
        SHAPE,
        arg("tolerance", Kind::Number, false, None, "the linear deflection"),
        arg("angular", Kind::Number, false, None, "the angular deflection, in radians"),
    ],
    result: "{triangles, edges, points, positions, normals, facets}",
    handler: crate::geometry::tessellate,
}
