//! Moving a shape: by a vector, an axis angle, or a whole placement.

use ferrocad_doc_api::schema::{Kind, arg};

use crate::schema::SHAPE;
use ferrocad_doc_api::verb_group;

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
}
