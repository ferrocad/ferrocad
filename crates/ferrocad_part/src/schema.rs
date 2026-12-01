//! The `"part"` namespace, described.
//!
//! `geometry.rs` implements these verbs; this file is their contract. The two are tied
//! together by [`every_described_verb_is_dispatched`], so adding a verb to one
//! without the other fails a test rather than a user.
//!
//! The description uses the doorway's schema types (`ferrocad_doc_api::schema`) because
//! the doorway is the one place both the document's verbs and a module's can name them.
//! Part names them here; the doorway never learns what a shape is.

use ferrocad_doc_api::schema::{ArgSpec, Kind, NamespaceSpec, arg, verb};

/// The `"part"` namespace: handles over kernel shapes.
///
/// The base table below plus the verb groups, whose declarations carry their own schema
/// entries. The result is built once, so a group's `SPECS` joins without a second list.
pub fn part() -> &'static NamespaceSpec {
    static PART: std::sync::OnceLock<NamespaceSpec> = std::sync::OnceLock::new();
    PART.get_or_init(|| {
        let mut verbs: Vec<ferrocad_doc_api::schema::VerbSpec> = BASE.verbs.to_vec();
        verbs.extend_from_slice(crate::primitives::SPECS);
        let verbs: &'static [ferrocad_doc_api::schema::VerbSpec] =
            Box::leak(verbs.into_boxed_slice());
        NamespaceSpec {
            name: BASE.name,
            summary: BASE.summary,
            verbs,
        }
    })
}

/// The shape handle a verb takes or answers (`{"$": "shape", "id": N}`).
const SHAPE: ArgSpec = arg(
    "shape",
    Kind::Handle,
    true,
    None,
    "a shape handle from an earlier verb",
);

static BASE: NamespaceSpec = NamespaceSpec {
    name: "part",
    summary: "Kernel geometry over shape handles; parks results in the handle table.",
    verbs: &[
        verb(
            "makeBox",
            "Build a box and park it as a shape handle.",
            false,
            &[
                arg("length", Kind::Number, true, None, "the length along x"),
                arg("width", Kind::Number, true, None, "the width along y"),
                arg("height", Kind::Number, true, None, "the height along z"),
            ],
            "{shape}",
        ),
        verb(
            "makeCylinder",
            "Build a cylinder and park it as a shape handle.",
            false,
            &[
                arg("radius", Kind::Number, true, None, "the radius"),
                arg("height", Kind::Number, true, None, "the height"),
                arg(
                    "base",
                    Kind::Vector,
                    false,
                    Some("[0,0,0]"),
                    "the base point",
                ),
                arg(
                    "direction",
                    Kind::Vector,
                    false,
                    Some("[0,0,1]"),
                    "the axis direction",
                ),
            ],
            "{shape}",
        ),
        verb(
            "makeCone",
            "Build a (truncated) cone and park it as a shape handle.",
            false,
            &[
                arg("radius1", Kind::Number, true, None, "the radius at the base"),
                arg("radius2", Kind::Number, true, None, "the radius at the top"),
                arg("height", Kind::Number, true, None, "the height"),
                arg("base", Kind::Vector, false, Some("[0,0,0]"), "the base point"),
                arg(
                    "direction",
                    Kind::Vector,
                    false,
                    Some("[0,0,1]"),
                    "the axis direction",
                ),
            ],
            "{shape}",
        ),
        verb(
            "makeCompound",
            "Join shapes into one compound and park it.",
            false,
            &[arg(
                "shapes",
                Kind::Array,
                true,
                None,
                "shape handles to join",
            )],
            "{shape}",
        ),
        verb(
            "makeWire",
            "Join edges into one wire and park it.",
            false,
            &[arg("edges", Kind::Array, true, None, "edge handles to join")],
            "{shape}",
        ),
        verb(
            "makeFace",
            "Build a face from boundary wires and park it.",
            false,
            &[arg(
                "wires",
                Kind::Array,
                true,
                None,
                "boundary wire handles; the first is the outer boundary",
            )],
            "{shape}",
        ),
        verb(
            "makePolygon",
            "Build a wire of straight segments through points and park it.",
            false,
            &[
                arg("points", Kind::Array, true, None, "[x, y, z] points"),
                arg(
                    "closed",
                    Kind::Boolean,
                    false,
                    Some("false"),
                    "join the last point back to the first",
                ),
            ],
            "{shape}",
        ),
        verb(
            "cut",
            "Remove one shape from another and park the result.",
            false,
            &[
                arg("shape", Kind::Handle, true, None, "the base shape"),
                arg("tool", Kind::Handle, true, None, "the shape to remove"),
                arg(
                    "tolerance",
                    Kind::Number,
                    false,
                    Some("0"),
                    "the fuzzy tolerance",
                ),
            ],
            "{shape}",
        ),
        verb(
            "fuse",
            "Union two shapes and park the result.",
            false,
            &[
                arg("shape", Kind::Handle, true, None, "the first shape"),
                arg("tool", Kind::Handle, true, None, "the second shape"),
                arg(
                    "tolerance",
                    Kind::Number,
                    false,
                    Some("0"),
                    "the fuzzy tolerance",
                ),
            ],
            "{shape}",
        ),
        verb(
            "common",
            "Intersect two shapes and park the result.",
            false,
            &[
                arg("shape", Kind::Handle, true, None, "the first shape"),
                arg("tool", Kind::Handle, true, None, "the second shape"),
                arg(
                    "tolerance",
                    Kind::Number,
                    false,
                    Some("0"),
                    "the fuzzy tolerance",
                ),
            ],
            "{shape}",
        ),
        verb(
            "translate",
            "Move a shape by a vector and park the result.",
            false,
            &[
                arg("shape", Kind::Handle, true, None, "the shape to move"),
                arg("vector", Kind::Vector, true, None, "the offset"),
            ],
            "{shape}",
        ),
        verb(
            "setPlacement",
            "Place a shape by a whole placement and park the result.",
            false,
            &[
                arg("shape", Kind::Handle, true, None, "the shape to place"),
                arg(
                    "placement",
                    Kind::Value,
                    true,
                    None,
                    "a {$: placement, base, rotation} value",
                ),
            ],
            "{shape}",
        ),
        verb(
            "rotate",
            "Rotate a shape about an axis and park the result.",
            false,
            &[
                arg("shape", Kind::Handle, true, None, "the shape to rotate"),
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
            "{shape}",
        ),
        verb(
            "volume",
            "Measure a shape's volume and surface area.",
            false,
            &[SHAPE],
            "{volume, area}",
        ),
        verb(
            "massProperties",
            "Measure a shape's length, area, volume and centre of mass.",
            false,
            &[SHAPE],
            "{length, area, volume, centerOfMass}",
        ),
        verb(
            "area",
            "Measure a shape's surface area.",
            false,
            &[SHAPE],
            "{area}",
        ),
        verb(
            "centerOfMass",
            "Measure a shape's centre of mass.",
            false,
            &[SHAPE],
            "{centerOfMass: [x, y, z]}",
        ),
        verb(
            "shapeType",
            "Report a shape's topological kind (Solid, Face, …).",
            false,
            &[SHAPE],
            "{shapeType: string}",
        ),
        verb(
            "isValid",
            "Whether the kernel's validity checks pass for every sub-shape.",
            false,
            &[SHAPE],
            "{valid: boolean}",
        ),
        verb(
            "isNull",
            "Whether the handle holds a null shape.",
            false,
            &[SHAPE],
            "{null: boolean}",
        ),
        verb(
            "surfaceType",
            "Report the kernel's name for a shape's surface.",
            false,
            &[SHAPE],
            "{surfaceType: string|null}",
        ),
        verb(
            "surface",
            "Describe the analytic surface backing a face.",
            false,
            &[SHAPE],
            "{surface: object|null}",
        ),
        verb(
            "outerWire",
            "Park a face's outer boundary wire and answer its handle.",
            false,
            &[SHAPE],
            "{wire: handle|null}",
        ),
        verb(
            "faces",
            "List a shape's faces as handles.",
            false,
            &[SHAPE],
            "{shapes: [handle]}",
        ),
        verb(
            "edges",
            "List a shape's edges as handles.",
            false,
            &[SHAPE],
            "{shapes: [handle]}",
        ),
        verb(
            "vertexes",
            "List a shape's vertices as handles.",
            false,
            &[SHAPE],
            "{shapes: [handle]}",
        ),
        verb(
            "solids",
            "List a shape's solids as handles.",
            false,
            &[SHAPE],
            "{shapes: [handle]}",
        ),
        verb(
            "shells",
            "List a shape's shells as handles.",
            false,
            &[SHAPE],
            "{shapes: [handle]}",
        ),
        verb(
            "wires",
            "List a shape's wires as handles.",
            false,
            &[SHAPE],
            "{shapes: [handle]}",
        ),
        verb(
            "boundBox",
            "Measure a shape's axis-aligned bounds.",
            false,
            &[SHAPE],
            "{boundBox: {min, max, valid}}",
        ),
        verb(
            "tessellate",
            "Count a shape's triangles, segments and points.",
            false,
            &[
                SHAPE,
                arg(
                    "tolerance",
                    Kind::Number,
                    false,
                    None,
                    "the linear deflection",
                ),
            ],
            "{triangles, edges, points}",
        ),
        verb(
            "release",
            "Drop a shape handle from the table.",
            false,
            &[SHAPE],
            "{released: boolean}",
        ),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_doc_api::namespace::NamespaceHandler;

    /// Every described verb reaches a handler: the base table or a group.
    ///
    /// The handler's own verb list derives from this schema, so this is the check that
    /// the dispatcher actually serves what the schema promises.
    #[test]
    fn every_described_verb_is_dispatched() {
        for spec in part().verbs {
            let error = crate::geometry::dispatch(&serde_json::json!({ "call": spec.name }))
                .err()
                .unwrap_or_default();
            assert!(
                !error.contains("unknown call"),
                "{} is described but not dispatched",
                spec.name
            );
        }
    }

    /// Every geometry verb parks or reads a handle; none edits the document.
    #[test]
    fn no_geometry_verb_writes_the_document() {
        for verb in part().verbs {
            assert!(!verb.writes, "{} must not be a document write", verb.name);
            assert!(
                !ferrocad_doc_api::namespace::is_write("part", verb.name),
                "{} is classified as a write",
                verb.name
            );
        }
    }

    #[test]
    fn every_required_arg_comes_before_every_optional_one() {
        for verb in part().verbs {
            let mut seen_optional = false;
            for arg in verb.args {
                if !arg.required {
                    seen_optional = true;
                } else {
                    assert!(
                        !seen_optional,
                        "{}: required `{}` follows an optional argument",
                        verb.name, arg.name
                    );
                }
            }
        }
    }

    /// The dumped description the manifest is assembled from is this table.
    #[test]
    fn the_checked_in_schema_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/script-api/part.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let text = text.replace("\r\n", "\n");
        assert_eq!(
            text,
            part().json_text(),
            "contracts/script-api/part.json is stale: run \
             `cargo run -p ferrocad_part --example schema > {}`",
            path.display()
        );
    }

    /// The generated JS facade carries every described verb.
    ///
    /// The facade is generated from this schema, so a new verb reaches the JS surface
    /// with no hand-written wrapper. This fails if a generated file stops covering a
    /// described verb (a stale file, or a generator that skipped one).
    #[test]
    fn the_generated_facade_covers_every_verb() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for file in ["../../js/ferrocad/index.js", "../../js/ferrocad/index.d.ts"] {
            let Ok(text) = std::fs::read_to_string(root.join(file)) else {
                continue;
            };
            for verb in part().verbs {
                assert!(
                    text.contains(&format!("  {}(", verb.name)),
                    "{file} is missing `{}`: run `python3 tools/script_api.py`",
                    verb.name
                );
            }
        }
    }
}
