//! Constructors that compose handles a read verb handed back.

use ferrocad_doc_api::schema::{Kind, arg};

use ferrocad_doc_api::verb_group;

verb_group! {
    "makeCompound": "Join shapes into one compound and park it.", writes: false,
    args: [ arg("shapes", Kind::Array, true, None, "shape handles to join") ],
    result: "{shape}",
    handler: crate::geometry::make_compound,

    "makeWire": "Join edges into one wire and park it.", writes: false,
    args: [ arg("edges", Kind::Array, true, None, "edge handles to join") ],
    result: "{shape}",
    handler: crate::geometry::make_wire,

    "makeFace": "Build a face from boundary wires and park it.", writes: false,
    args: [ arg(
        "wires",
        Kind::Array,
        true,
        None,
        "boundary wire handles; the first is the outer boundary",
    ) ],
    result: "{shape}",
    handler: crate::geometry::make_face,

    "makePolygon": "Build a wire of straight segments through points and park it.", writes: false,
    args: [
        arg("points", Kind::Array, true, None, "[x, y, z] points"),
        arg(
            "closed",
            Kind::Boolean,
            false,
            Some("false"),
            "join the last point back to the first",
        ),
    ],
    result: "{shape}",
    handler: crate::polygon::make_polygon,
}
