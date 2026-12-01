//! The document verbs, declared once with [`verb_group_events!`](crate::verbs::verb_group_events).

use ferrocad_protocol::DocumentEvent;
use serde_json::Value;

use crate::schema::{DOCUMENT, Kind, arg};
use crate::verb_group_events;

/// `document` answers no events; wrap its value so the group has one shape.
fn document(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    Ok((crate::document_value(request)?, Vec::new()))
}

/// `properties` answers no events; wrap its value so the group has one shape.
fn properties(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    Ok((crate::properties(request)?, Vec::new()))
}

verb_group_events! {
    "document": "List the document and its objects.", writes: false,
    args: [
        DOCUMENT,
        arg(
            "objects",
            Kind::Boolean,
            false,
            Some("true"),
            "include the object rows; false answers the header alone",
        ),
    ],
    result: "the document payload (null when no document is active)",
    handler: document,

    "names": "List the document's object names in dependency order.", writes: false,
    args: [ DOCUMENT ],
    result: "{names: string[]}",
    handler: crate::names_call,

    "object": "Read one object's header, and its property rows unless asked not to.",
    writes: false,
    args: [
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
    result: "one object's row",
    handler: crate::object_call,

    "properties": "Read one object's property rows.", writes: false,
    args: [
        arg("object", Kind::String, true, None, "the object's name"),
        DOCUMENT,
    ],
    result: "property rows",
    handler: properties,

    "get": "Read one property's typed value.", writes: false,
    args: [
        arg("object", Kind::String, true, None, "the object's name"),
        arg("property", Kind::String, true, None, "the property's name"),
        DOCUMENT,
    ],
    result: "{object, property, value}",
    handler: crate::get,

    "create": "Create an object of a type the host registered, in one transaction.",
    writes: true,
    args: [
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
    result: "{name, properties, recomputed}",
    handler: crate::create,

    "set": "Set one property, in one transaction, then recompute.", writes: true,
    args: [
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
    result: "{object, property, value}",
    handler: crate::set,

    "declare": "Add a property to an existing object, in one transaction.", writes: true,
    args: [
        arg("object", Kind::String, true, None, "the object's name"),
        arg("type", Kind::String, true, None, "the property type id"),
        arg("name", Kind::String, true, None, "the property's name"),
        arg("group", Kind::String, false, Some("\"\""), "the property group"),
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
    result: "{object, property}",
    handler: crate::declare,

    "delete": "Remove one object, in one transaction, then recompute.", writes: true,
    args: [
        arg("object", Kind::String, true, None, "the object's name"),
        DOCUMENT,
    ],
    result: "the removed object's name",
    handler: crate::delete,

    "recompute": "Execute the document's dependency graph.", writes: true,
    args: [ DOCUMENT ],
    result: "{recomputed: number}",
    handler: crate::recompute,
}
