//! The verb-group macro: one declaration per verb.
//!
//! The end state is that a verb is written **once**. A group declares each verb's name,
//! summary, arguments, result and handler in one place, and the macro emits the two
//! things the doorway needs: the schema entries (`SPECS`) and the dispatch arms
//! (`handle`). The handler and the description therefore cannot drift, and the JSON the
//! generators read is a projection of this declaration rather than a second copy.
//!
//! A namespace joins groups by concatenating their `SPECS` into its schema and trying
//! each group's `handle` before its own table (see `schema.rs` and `geometry.rs`).
//! Adding a verb to a group is one entry here; adding a group is one module plus one
//! line in each of those two places.
//!
//! An argument is the same `arg(...)` expression the schema types already use, so a
//! shared descriptor (like `SHAPE`) is reused rather than respelled.
//!
//! ```text
//! verb_group! {
//!     "makeSphere": "Build a sphere.", writes: false,
//!     args: [ arg("radius", Kind::Number, true, None, "the radius") ],
//!     result: "{shape}",
//!     handler: crate::geometry::make_sphere,
//! }
//! ```

macro_rules! verb_group {
    (
        $(
            $name:literal : $summary:literal, writes: $writes:literal,
            args: [ $( $arg:expr ),* $(,)? ],
            result: $result:literal,
            handler: $handler:path
        ),* $(,)?
    ) => {
        /// The schema entries this group declares, in declaration order.
        pub(crate) const SPECS: &[ferrocad_doc_api::schema::VerbSpec] = &[
            $(
                ferrocad_doc_api::schema::verb(
                    $name,
                    $summary,
                    $writes,
                    &[ $( $arg ),* ],
                    $result,
                )
            ),*
        ];

        /// Run the verb named `call`, or `None` when this group does not serve it.
        pub(crate) fn handle(
            call: &str,
            request: &serde_json::Value,
        ) -> Option<Result<serde_json::Value, String>> {
            match call {
                $( $name => Some($handler(request)), )*
                _ => None,
            }
        }
    };
}

pub(crate) use verb_group;
