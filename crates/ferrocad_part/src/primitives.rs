//! Primitive constructors, declared once with [`verb_group!`](crate::verbs::verb_group).

use ferrocad_doc_api::schema::{Kind, arg};

use ferrocad_doc_api::verb_group;

verb_group! {
    "makeBox": "Build a box and park it as a shape handle.", writes: false,
    args: [
        arg("length", Kind::Number, true, None, "the length along x"),
        arg("width", Kind::Number, true, None, "the width along y"),
        arg("height", Kind::Number, true, None, "the height along z"),
        arg("base", Kind::Vector, false, Some("[0,0,0]"), "the corner point"),
        arg("direction", Kind::Vector, false, Some("[0,0,1]"), "the height direction"),
    ],
    result: "{shape}",
    handler: crate::geometry::make_box,

    "makeCylinder": "Build a cylinder and park it as a shape handle.", writes: false,
    args: [
        arg("radius", Kind::Number, true, None, "the radius"),
        arg("height", Kind::Number, true, None, "the height"),
        arg("base", Kind::Vector, false, Some("[0,0,0]"), "the base point"),
        arg("direction", Kind::Vector, false, Some("[0,0,1]"), "the axis direction"),
    ],
    result: "{shape}",
    handler: crate::geometry::make_cylinder,

    "makeSphere": "Build a sphere and park it as a shape handle.", writes: false,
    args: [
        arg("radius", Kind::Number, true, None, "the radius"),
        arg("center", Kind::Vector, false, Some("[0,0,0]"), "the centre"),
    ],
    result: "{shape}",
    handler: crate::geometry::make_sphere,

    "makeCone": "Build a (truncated) cone and park it as a shape handle.", writes: false,
    args: [
        arg("radius1", Kind::Number, true, None, "the radius at the base"),
        arg("radius2", Kind::Number, true, None, "the radius at the top"),
        arg("height", Kind::Number, true, None, "the height"),
        arg("base", Kind::Vector, false, Some("[0,0,0]"), "the base point"),
        arg("direction", Kind::Vector, false, Some("[0,0,1]"), "the axis direction"),
    ],
    result: "{shape}",
    handler: crate::geometry::make_cone,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_group_declares_its_verbs_and_answers_only_them() {
        for name in ["makeBox", "makeCylinder", "makeSphere", "makeCone"] {
            assert!(SPECS.iter().any(|spec| spec.name == name), "{name}");
        }
        assert!(handle("makeSphere-typo", &serde_json::json!({})).is_none());
    }
}
