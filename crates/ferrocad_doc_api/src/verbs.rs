//! Verb-group macros: one declaration per verb.
//!
//! A group declares each verb's name, summary, arguments, result and handler once, and
//! the macro emits the schema entries (`SPECS`) and the dispatch arms (`handle`). The
//! handler and the description therefore cannot drift, and the dumped schema is a
//! projection of the declaration rather than a second copy.
//!
//! Two variants, because the two namespaces answer differently:
//!
//! - [`verb_group!`] is value-only: `handle` returns `Option<Result<Value, String>>`.
//!   The `"part"` namespace uses it.
//! - [`verb_group_events!`] carries the document events a verb announces: `handle`
//!   returns `Option<Result<(Value, Vec<DocumentEvent>), String>>`. The `"doc"`
//!   namespace uses it.
//!
//! An argument is the same `arg(...)` expression the schema types use, so a shared
//! descriptor (like `SHAPE` or `DOCUMENT`) is reused rather than respelled.
//!
//! ```text
//! verb_group! {
//!     "makeSphere": "Build a sphere.", writes: false,
//!     args: [ arg("radius", Kind::Number, true, None, "the radius") ],
//!     result: "{shape}",
//!     handler: crate::geometry::make_sphere,
//! }
//! ```

#[macro_export]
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
        pub(crate) const SPECS: &[$crate::schema::VerbSpec] = &[
            $(
                $crate::schema::verb(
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

#[macro_export]
macro_rules! verb_group_events {
    (
        $(
            $name:literal : $summary:literal, writes: $writes:literal,
            args: [ $( $arg:expr ),* $(,)? ],
            result: $result:literal,
            handler: $handler:path
        ),* $(,)?
    ) => {
        /// The schema entries this group declares, in declaration order.
        pub(crate) const SPECS: &[$crate::schema::VerbSpec] = &[
            $(
                $crate::schema::verb(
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
        ) -> Option<Result<(serde_json::Value, Vec<ferrocad_protocol::DocumentEvent>), String>>
        {
            match call {
                $( $name => Some($handler(request)), )*
                _ => None,
            }
        }
    };
}

