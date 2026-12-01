//! The sub-shape lists: each parks the sub-shapes and answers their handles.

use ferrocad_geom::ElementKind;
use serde_json::Value;

use crate::geometry::element_list;
use crate::schema::SHAPE;
use ferrocad_doc_api::verb_group;

fn faces(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Face)
}

fn edges(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Edge)
}

fn vertexes(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Vertex)
}

fn solids(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Solid)
}

fn shells(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Shell)
}

fn wires(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Wire)
}

verb_group! {
    "faces": "List a shape's faces as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: faces,

    "edges": "List a shape's edges as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: edges,

    "vertexes": "List a shape's vertices as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: vertexes,

    "solids": "List a shape's solids as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: solids,

    "shells": "List a shape's shells as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: shells,

    "wires": "List a shape's wires as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: wires,
}
