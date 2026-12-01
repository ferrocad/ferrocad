//! The `"part"` namespace, described.
//!
//! `geometry.rs` implements these verbs; this file is their contract. The two are tied
//! together by [`every_described_verb_is_dispatched`], so adding a verb to one
//! without the other fails a test rather than a user.
//!
//! The description uses the doorway's schema types (`ferrocad_doc_api::schema`) because
//! the doorway is the one place both the document's verbs and a module's can name them.
//! Part names them here; the doorway never learns what a shape is.

use ferrocad_doc_api::schema::{ArgSpec, Kind, NamespaceSpec, arg};

/// The `"part"` namespace: handles over kernel shapes.
///
/// Assembled from the verb groups, whose declarations carry their own schema entries.
/// The result is built once, so a group's `SPECS` joins without a second list.
pub fn part() -> &'static NamespaceSpec {
    const GROUPS: &[&[ferrocad_doc_api::schema::VerbSpec]] = &[
        crate::primitives::SPECS,
        crate::constructors::SPECS,
        crate::curves::SPECS,
        crate::edge::SPECS,
        crate::solids::SPECS,
        crate::booleans::SPECS,
        crate::dress::SPECS,
        crate::transforms::SPECS,
        crate::reads::SPECS,
        crate::evaluate::SPECS,
        crate::shapes::SPECS,
        crate::faces::SPECS,
        crate::geomops::SPECS,
        crate::massprops::SPECS,
        crate::elements::SPECS,
        crate::handles::SPECS,
    ];
    static PART: std::sync::OnceLock<NamespaceSpec> = std::sync::OnceLock::new();
    PART.get_or_init(|| {
        let mut verbs: Vec<ferrocad_doc_api::schema::VerbSpec> = Vec::new();
        for group in GROUPS {
            verbs.extend_from_slice(group);
        }
        let verbs: &'static [ferrocad_doc_api::schema::VerbSpec] =
            Box::leak(verbs.into_boxed_slice());
        NamespaceSpec {
            name: "part",
            summary: "Kernel geometry over shape handles; parks results in the handle table.",
            verbs,
        }
    })
}

/// The shape handle a verb takes or answers (`{"$": "shape", "id": N}`).
pub(crate) const SHAPE: ArgSpec = arg(
    "shape",
    Kind::Handle,
    true,
    None,
    "a shape handle from an earlier verb",
);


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

}
