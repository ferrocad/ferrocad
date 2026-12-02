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

    "makeHelix": "Build a circular or conical helix edge and park it.", writes: false,
    args: [
        arg("pitch", Kind::Number, true, None, "the axial rise per turn"),
        arg("height", Kind::Number, true, None, "the axial height"),
        arg("radius", Kind::Number, true, None, "the base radius"),
        arg(
            "angle",
            Kind::Number,
            false,
            Some("-1"),
            "the cone half-angle in degrees; negative selects a cylinder",
        ),
        arg(
            "pleft",
            Kind::Boolean,
            false,
            Some("false"),
            "turn left-handed",
        ),
        arg(
            "pvertHeight",
            Kind::Boolean,
            false,
            Some("false"),
            "the new-style conical height",
        ),
    ],
    result: "{shape}",
    handler: crate::geometry::make_helix,

    "makeLongHelix": "Build a helix wire split at whole turns and park it.", writes: false,
    args: [
        arg("pitch", Kind::Number, true, None, "the axial rise per turn"),
        arg("height", Kind::Number, true, None, "the axial height"),
        arg("radius", Kind::Number, true, None, "the base radius"),
        arg(
            "angle",
            Kind::Number,
            false,
            Some("-1"),
            "the cone half-angle in degrees; negative selects a cylinder",
        ),
        arg(
            "pleft",
            Kind::Boolean,
            false,
            Some("false"),
            "turn left-handed",
        ),
    ],
    result: "{shape}",
    handler: crate::geometry::make_long_helix,
}
