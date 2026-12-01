//! Primitive constructors, declared once with [`verb_group!`](crate::verbs::verb_group).
//!
//! The first group, and the proof of the destination: `makeSphere` is written here once
//! as a declaration, and the macro produces both its schema entry and its dispatch arm.

use crate::verbs::verb_group;

verb_group! {
    "makeSphere": "Build a sphere and park it as a shape handle.", writes: false,
    args: [
        "radius": Number, true, None, "the radius",
        "center": Vector, false, Some("[0,0,0]"), "the centre",
    ],
    result: "{shape}",
    handler: crate::geometry::make_sphere
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_group_declares_its_verb_and_answers_only_it() {
        assert!(SPECS.iter().any(|spec| spec.name == "makeSphere"));
        assert!(handle("makeSphere-typo", &serde_json::json!({})).is_none());
    }
}
