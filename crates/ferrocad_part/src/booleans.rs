//! The two-shape booleans.

use ferrocad_doc_api::schema::{Kind, arg};
use serde_json::Value;

use crate::geometry::{Boolean, boolean};
use crate::schema::SHAPE;
use ferrocad_doc_api::verb_group;

fn cut(request: &Value) -> Result<Value, String> {
    boolean(request, Boolean::Cut)
}

fn fuse(request: &Value) -> Result<Value, String> {
    boolean(request, Boolean::Fuse)
}

fn common(request: &Value) -> Result<Value, String> {
    boolean(request, Boolean::Common)
}

verb_group! {
    "cut": "Remove one shape from another and park the result.", writes: false,
    args: [
        SHAPE,
        arg("tool", Kind::Handle, true, None, "the shape to remove"),
        arg("tolerance", Kind::Number, false, Some("0"), "the fuzzy tolerance"),
    ],
    result: "{shape}",
    handler: cut,

    "fuse": "Union two shapes and park the result.", writes: false,
    args: [
        SHAPE,
        arg("tool", Kind::Handle, true, None, "the second shape"),
        arg("tolerance", Kind::Number, false, Some("0"), "the fuzzy tolerance"),
    ],
    result: "{shape}",
    handler: fuse,

    "common": "Intersect two shapes and park the result.", writes: false,
    args: [
        SHAPE,
        arg("tool", Kind::Handle, true, None, "the second shape"),
        arg("tolerance", Kind::Number, false, Some("0"), "the fuzzy tolerance"),
    ],
    result: "{shape}",
    handler: common,
}
