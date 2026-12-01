//! The script API, described once.
//!
//! Every namespace is a name, a summary and a list of verbs; every verb is a name, a
//! summary, whether it writes, its arguments and its result. That description is data,
//! not behaviour: the verbs are implemented next door (`super::dispatch_doc`, or a
//! module's handler), and a test here fails if the two drift apart.
//!
//! The doorway owns the *types* because it is the one place both the document verbs and
//! a module's verbs can name them. `ferrocad_part` builds its own [`NamespaceSpec`] with
//! these types; this crate never learns what a shape is. A dump of every namespace is
//! assembled by `tools/script_api.py` into `contracts/python-api-manifest.json`, the
//! signature gate [`docs/developer/architecture/python-api.md`] item 12 proposes.
//!
//! [`docs/developer/architecture/python-api.md`]: https://github.com/ferrocad/ferrocad/blob/main/docs/developer/architecture/python-api.md

use serde_json::{Map, Value, json};

/// The schema's own version, not the protocol's. Bump it when the shape of this
/// description changes, so a generator can refuse a file it does not understand.
pub const SCHEMA_VERSION: u32 = 1;

/// The kind of a verb argument, as a wire-facing name.
///
/// It is documentation and generation input, not a validator: the implementation still
/// interprets the value (`ops` does for the document verbs). A `handle` is the
/// `{"$": "shape", "id": N}` tag, a `vector` a `[x, y, z]` array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A string.
    String,
    /// A number.
    Number,
    /// A boolean.
    Boolean,
    /// A `[x, y, z]` array.
    Vector,
    /// A `{"$": "shape", "id": N}` handle.
    Handle,
    /// An array.
    Array,
    /// A typed value of any shape (`ops::value_to_property` reads it).
    Value,
    /// Anything the verb accepts as-is.
    Any,
}

impl Kind {
    /// The name used in the dumped schema.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::String => "string",
            Kind::Number => "number",
            Kind::Boolean => "boolean",
            Kind::Vector => "vector",
            Kind::Handle => "handle",
            Kind::Array => "array",
            Kind::Value => "value",
            Kind::Any => "any",
        }
    }
}

/// One verb argument.
#[derive(Clone, Copy, Debug)]
pub struct ArgSpec {
    /// The request key.
    pub name: &'static str,
    /// What the value is.
    pub kind: Kind,
    /// Whether the caller must supply it.
    pub required: bool,
    /// The wire default when it is optional (`"true"`, `"0"`, `"[0,0,0]"`), if any.
    pub default: Option<&'static str>,
    /// One sentence, for a generated stub or a help page.
    pub summary: &'static str,
}

pub const fn arg(
    name: &'static str,
    kind: Kind,
    required: bool,
    default: Option<&'static str>,
    summary: &'static str,
) -> ArgSpec {
    ArgSpec {
        name,
        kind,
        required,
        default,
        summary,
    }
}

/// One verb of a namespace.
#[derive(Clone, Copy, Debug)]
pub struct VerbSpec {
    /// The `call` name.
    pub name: &'static str,
    /// One sentence.
    pub summary: &'static str,
    /// Whether it changes the document (the sandbox's read-only rule reads this).
    pub writes: bool,
    /// Its arguments, in the order a facade should take them.
    pub args: &'static [ArgSpec],
    /// The result's shape, in prose.
    pub result: &'static str,
}

pub const fn verb(
    name: &'static str,
    summary: &'static str,
    writes: bool,
    args: &'static [ArgSpec],
    result: &'static str,
) -> VerbSpec {
    VerbSpec {
        name,
        summary,
        writes,
        args,
        result,
    }
}

/// One namespace: the document's verbs, or a module's.
#[derive(Clone, Copy, Debug)]
pub struct NamespaceSpec {
    /// The `namespace` name (`"doc"` when the request names none).
    pub name: &'static str,
    /// One sentence.
    pub summary: &'static str,
    /// Its verbs, in the order they are worth listing.
    pub verbs: &'static [VerbSpec],
}

impl NamespaceSpec {
    /// The verb named `name`, if this namespace serves it.
    pub fn verb(&self, name: &str) -> Option<&'static VerbSpec> {
        self.verbs.iter().find(|verb| verb.name == name)
    }

    /// This description as JSON, with keys sorted so a dumped file is stable.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("schema".to_string(), json!(SCHEMA_VERSION));
        map.insert("namespace".to_string(), json!(self.name));
        map.insert("summary".to_string(), json!(self.summary));
        map.insert(
            "verbs".to_string(),
            Value::Array(self.verbs.iter().map(VerbSpec::to_json).collect()),
        );
        Value::Object(map)
    }

    /// [`Self::to_json`], pretty-printed with a trailing newline (a dumped file).
    pub fn json_text(&self) -> String {
        let mut text =
            serde_json::to_string_pretty(&self.to_json()).expect("a namespace schema serializes");
        text.push('\n');
        text
    }
}

impl VerbSpec {
    /// This verb as JSON, with keys sorted so a dumped file is stable.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_string(), json!(self.name));
        map.insert("summary".to_string(), json!(self.summary));
        map.insert("writes".to_string(), json!(self.writes));
        map.insert("result".to_string(), json!(self.result));
        map.insert(
            "args".to_string(),
            Value::Array(self.args.iter().map(ArgSpec::to_json).collect()),
        );
        Value::Object(map)
    }
}

impl ArgSpec {
    /// This argument as JSON, with keys sorted so a dumped file is stable.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_string(), json!(self.name));
        map.insert("kind".to_string(), json!(self.kind.as_str()));
        map.insert("required".to_string(), json!(self.required));
        map.insert(
            "default".to_string(),
            match self.default {
                Some(default) => json!(default),
                None => Value::Null,
            },
        );
        map.insert("summary".to_string(), json!(self.summary));
        Value::Object(map)
    }
}

/// The document namespace, served by the doorway itself.
///
/// The order is the order `dispatch_doc` matches, so a reader can compare the two
/// without sorting.
pub fn doc() -> &'static NamespaceSpec {
    &DOC
}

/// The `document` selector every document verb takes.
const DOCUMENT: ArgSpec = arg(
    "document",
    Kind::String,
    false,
    None,
    "the document name; absent means the active document",
);

static DOC: NamespaceSpec = NamespaceSpec {
    name: "doc",
    summary: "The document's objects, properties and transactions.",
    verbs: &[
        verb(
            "document",
            "List the document and its objects.",
            false,
            &[DOCUMENT],
            "the document payload (null when no document is active)",
        ),
        verb(
            "names",
            "List the document's object names in dependency order.",
            false,
            &[DOCUMENT],
            "{names: string[]}",
        ),
        verb(
            "object",
            "Read one object's header, and its property rows unless asked not to.",
            false,
            &[
                arg("object", Kind::String, true, None, "the object's name"),
                arg(
                    "properties",
                    Kind::Boolean,
                    false,
                    Some("true"),
                    "include the property rows",
                ),
                DOCUMENT,
            ],
            "one object's row",
        ),
        verb(
            "properties",
            "Read one object's property rows.",
            false,
            &[
                arg("object", Kind::String, true, None, "the object's name"),
                DOCUMENT,
            ],
            "property rows",
        ),
        verb(
            "get",
            "Read one property's typed value.",
            false,
            &[
                arg("object", Kind::String, true, None, "the object's name"),
                arg("property", Kind::String, true, None, "the property's name"),
                DOCUMENT,
            ],
            "{object, property, value}",
        ),
        verb(
            "create",
            "Create an object of a type the host registered, in one transaction.",
            true,
            &[
                arg("type", Kind::String, true, None, "the object type id"),
                arg(
                    "name",
                    Kind::String,
                    false,
                    Some("\"\""),
                    "the object name; empty asks for the type's default",
                ),
                arg(
                    "properties",
                    Kind::Value,
                    false,
                    Some("{}"),
                    "initial property values",
                ),
                DOCUMENT,
            ],
            "{name, properties, recomputed}",
        ),
        verb(
            "set",
            "Set one property, in one transaction, then recompute.",
            true,
            &[
                arg("object", Kind::String, true, None, "the object's name"),
                arg("property", Kind::String, true, None, "the property's name"),
                arg(
                    "value",
                    Kind::Value,
                    true,
                    None,
                    "the typed value (editor text is accepted)",
                ),
                DOCUMENT,
            ],
            "{object, property, value}",
        ),
        verb(
            "declare",
            "Add a property to an existing object, in one transaction.",
            true,
            &[
                arg("object", Kind::String, true, None, "the object's name"),
                arg("type", Kind::String, true, None, "the property type id"),
                arg("name", Kind::String, true, None, "the property's name"),
                arg(
                    "group",
                    Kind::String,
                    false,
                    Some("\"\""),
                    "the property group",
                ),
                arg("doc", Kind::String, false, Some("\"\""), "the tooltip"),
                arg(
                    "status",
                    Kind::Number,
                    false,
                    Some("0"),
                    "the property status bits",
                ),
                DOCUMENT,
            ],
            "{object, property}",
        ),
        verb(
            "delete",
            "Remove one object, in one transaction, then recompute.",
            true,
            &[
                arg("object", Kind::String, true, None, "the object's name"),
                DOCUMENT,
            ],
            "the removed object's name",
        ),
        verb(
            "recompute",
            "Execute the document's dependency graph.",
            true,
            &[DOCUMENT],
            "{recomputed: number}",
        ),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    /// The verbs `dispatch_doc` accepts. A new arm belongs here *and* in [`DOC`];
    /// `the_dispatch_and_the_schema_agree` in `lib.rs` is the other half of the check.
    const DISPATCHED: &[&str] = &[
        "document",
        "names",
        "object",
        "properties",
        "get",
        "create",
        "set",
        "declare",
        "delete",
        "recompute",
    ];

    #[test]
    fn every_dispatched_verb_is_described_and_nothing_else() {
        let mut described: Vec<&str> = doc().verbs.iter().map(|verb| verb.name).collect();
        let mut expected: Vec<&str> = DISPATCHED.to_vec();
        described.sort_unstable();
        expected.sort_unstable();
        assert_eq!(described, expected, "the schema and the dispatch list differ");
    }

    #[test]
    fn the_write_flag_is_the_protocols() {
        for verb in doc().verbs {
            assert_eq!(
                verb.writes,
                ferrocad_protocol::document_api::is_write(verb.name),
                "{}: the schema and `is_write` disagree",
                verb.name
            );
        }
    }

    #[test]
    fn every_required_arg_comes_before_every_optional_one() {
        // A generated facade takes arguments positionally, so an optional one before a
        // required one would make a correct call impossible to write.
        for verb in doc().verbs {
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

    #[test]
    fn an_optional_arg_with_a_default_is_not_also_required() {
        for verb in doc().verbs {
            for arg in verb.args {
                assert!(
                    !(arg.default.is_some() && arg.required),
                    "{}: `{}` is required but has a default",
                    verb.name,
                    arg.name
                );
            }
        }
    }

    /// The dumped description the manifest is assembled from is this table.
    ///
    /// Read at run time (not `include_str!`), so packaging the crate alone does not
    /// depend on a file outside it.
    #[test]
    fn the_checked_in_schema_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/script-api/doc.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        // A Windows checkout may rewrite line endings; the generator always emits LF.
        let text = text.replace("\r\n", "\n");
        assert_eq!(
            text,
            doc().json_text(),
            "contracts/script-api/doc.json is stale: run \
             `cargo run -p ferrocad_doc_api --example schema > {}`",
            path.display()
        );
    }
}
