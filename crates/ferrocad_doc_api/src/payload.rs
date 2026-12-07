//! The document as a JSON payload: what a script runtime sees.
//!
//! One presenter, two consumers. `ferrocad_shell_pywasm` hands these rows to the
//! Python facade, and [`crate::DocApi`] answers the addon verbs with them. The kind
//! and the display text come from `ferrocad_core::present`, exactly as the property
//! pane decides them, so a JS addon, a Python script and the pane cannot drift.
//!
//! The shape is the one `python/ferrocad_shell` already reads:
//!
//! ```json
//! { "name": "Sample",
//!   "undo_count": 0, "redo_count": 0,
//!   "objects": [ { "name": "Box", "label": "Box", "type_id": "Part::Box",
//!                  "entity": 1,
//!                  "additional_type_ids": ["Part", "Box"],
//!                  "properties": [ { "name": "Length", "type_id": "App::PropertyLength",
//!                                    "kind": "quantity", "value": "10 mm",
//!                                    "status": [], "choices": [] } ],
//!                  "driven": [],
//!                  "state": ["Up-to-date"], "status": "Valid" } ] }
//! ```
//!
//! `entity` is the pick identity the stage uses for the object (`id + 1`, the same
//! convention `DocumentBackend` assigns), so a display hook that answers for an object
//! can echo it and a pick still resolves to the right name.
//!
//! `status` is the names of the property's flag mask, the way FreeCAD's
//! `getTypeOfProperty` reports it. A facade has to answer that call, and without the
//! names in the payload it would have to invent something (the wasm Python half used
//! to answer with the type's last segment).
//!
//! `state`/`status` are `DocumentObject.State`/`getStatusString`, computed by
//! `present`'s one rule (the bindings use the same functions), so a script can ask an
//! object whether its last rebuild failed without a native call.
//!
//! `undo_count`/`redo_count` are FreeCAD's `UndoCount`/`RedoCount`
//! (`getAvailableUndos`/`getAvailableRedos`), read from the document's transaction
//! stacks. They are additive — a reader that does not know them ignores them — and the
//! wasm Python facade's `Document` is the one that reads them today, because a
//! command's `IsActive` otherwise has no way to tell whether an undo is available.

use std::sync::MutexGuard;

use ferrocad_core::{Document, DocumentHandle, DocumentObject, Property, present, status_names};
use serde_json::{Value, json};

/// The active document and its shared handle, if one is open.
///
/// The registry lock is released before the handle is locked, the same order
/// `DocumentBackend` keeps: a callback that walks from the document back to the
/// registry must not deadlock against the other order.
pub fn active() -> Option<(String, DocumentHandle)> {
    let registry = ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let name = registry.active()?.to_string();
    let handle = registry.get(&name)?;
    drop(registry);
    Some((name, handle))
}

/// The document named `name` and its shared handle, if it is open.
pub fn named(name: &str) -> Option<(String, DocumentHandle)> {
    let registry = ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let handle = registry.get(name)?;
    drop(registry);
    Some((name.to_string(), handle))
}

/// Lock a document handle, ignoring a previous owner's panic.
pub fn lock(handle: &DocumentHandle) -> MutexGuard<'_, Document> {
    handle.lock().unwrap_or_else(|error| error.into_inner())
}

/// The active document as a payload value, or `None` when nothing is open.
pub fn active_value() -> Option<Value> {
    let (name, handle) = active()?;
    let document = lock(&handle);
    Some(value(&name, &document))
}

/// [`active_value`] as text (`null` when nothing is open).
pub fn active_json() -> String {
    match active_value() {
        Some(value) => value.to_string(),
        None => "null".to_string(),
    }
}

/// A document under the name it is known by.
pub fn value(name: &str, document: &Document) -> Value {
    let mut value = header(name, document);
    let objects: Vec<Value> = document
        .topological_sorted_objects()
        .into_iter()
        .filter_map(|id| document.object(id))
        .map(object_value)
        .collect();
    if let Value::Object(map) = &mut value {
        map.insert("objects".to_string(), Value::Array(objects));
    }
    value
}

/// The document row **without** the object rows.
///
/// A history or drawable read wants only `name`, `undo_count`, `redo_count` and
/// `drawable`; an object's property rows are about 5 KB each, so rendering them to throw
/// them away is the expensive half. `{"call": "document", "objects": false}` asks for
/// this header alone — the same idea as `object`'s `properties: false`.
pub fn header(name: &str, document: &Document) -> Value {
    // `Document.drawableObjects()`: the objects the viewport draws, by name. The
    // browser's RustPython binding projects the document through this payload, so the
    // names travel here rather than through a second visibility copy.
    let drawable: Vec<String> = ferrocad_core::drawable(document)
        .into_iter()
        .filter_map(|id| document.object(id))
        .map(|object| object.name.clone())
        .collect();
    // Built key by key, not with `json!`: the macro runs `serde_json::to_value` on an
    // interpolated expression, which would reserialize every object row a second time.
    let mut value = serde_json::Map::new();
    value.insert("name".to_string(), Value::String(name.to_string()));
    // An active (uncommitted) transaction counts, which is what
    // `PyDocument::UndoCount` (`undo_names().len()`) already reports to CPython.
    value.insert("undo_count".to_string(), json!(document.available_undos(0)));
    value.insert("redo_count".to_string(), json!(document.available_redos(0)));
    value.insert("undo_names".to_string(), json!(document.undo_names()));
    value.insert("redo_names".to_string(), json!(document.redo_names()));
    value.insert("drawable".to_string(), json!(drawable));
    Value::Object(value)
}

/// The document's object names, in the order [`value`] lists them.
///
/// A tree, a lookup or a script's `Objects` wants the names, not every property row;
/// the full payload costs about 5 KB per object.
pub fn names(document: &Document) -> Vec<String> {
    document
        .topological_sorted_objects()
        .into_iter()
        .filter_map(|id| document.object(id))
        .map(|object| object.name.clone())
        .collect()
}

/// [`value`] as text.
pub fn render(name: &str, document: &Document) -> String {
    value(name, document).to_string()
}

/// One object's rows.
pub fn object_value(object: &DocumentObject) -> Value {
    object_map(object, Some(property_rows(object)))
}

/// One object's row without its property rows.
///
/// `Label`, `TypeId`, `State` and `getStatusString` are object fields, not property
/// values, and the rows are about 5 KB per object; a caller that wants only the header
/// should not pay for them.
pub fn object_header(object: &DocumentObject) -> Value {
    object_map(object, None)
}

fn object_map(object: &DocumentObject, properties: Option<Vec<Value>>) -> Value {
    // As in [`value`]: the rows are moved in, not interpolated through `json!`.
    let mut value = serde_json::Map::new();
    value.insert("name".to_string(), json!(object.name));
    value.insert("label".to_string(), json!(object.label));
    value.insert("type_id".to_string(), json!(object.type_id));
    // The stage's pick identity (`DocumentBackend` assigns `id + 1`): a display
    // hook echoes it so a pick of its mesh resolves to this object's name.
    value.insert("entity".to_string(), json!(object.id as u32 + 1));
    value.insert(
        "additional_type_ids".to_string(),
        json!(object
            .type_id
            .split("::")
            .map(str::to_string)
            .collect::<Vec<_>>()),
    );
    if let Some(properties) = properties {
        value.insert("properties".to_string(), Value::Array(properties));
    }
    value.insert(
        "driven".to_string(),
        json!(object.expressions.keys().cloned().collect::<Vec<_>>()),
    );
    value.insert(
        "state".to_string(),
        json!(present::object_state(object.invalid, object.must_execute)),
    );
    value.insert(
        "status".to_string(),
        json!(present::object_status(
            object.invalid,
            object.must_execute,
            object.error.as_deref()
        )),
    );
    value.insert("error".to_string(), json!(object.error));
    Value::Object(value)
}

/// One object's property rows, in [`row`]'s shape.
///
/// Shared by [`object_value`] and the `properties` verb, so a caller that wants only
/// the rows does not build an object payload to throw the rest away.
pub fn property_rows(object: &DocumentObject) -> Vec<Value> {
    object
        .properties
        .iter()
        .map(|(name, value)| row(name, value, object.properties.status(name)))
        .collect()
}

/// One property row: the trait asks for a value, a type and a kind; `present` owns
/// the last two. `status` is the flag mask's names (`getTypeOfProperty`).
fn row(name: &str, value: &Property, status: Option<u32>) -> Value {
    // The shell's `PropRow.kind` is `""` for a property with no editor, and the
    // script's `properties()` reads a non-empty kind as "editable".
    let kind = present::kind(value).map(|kind| kind.as_str()).unwrap_or("");
    json!({
        "name": name,
        "type_id": value.type_name(),
        "kind": kind,
        "value": present::format(value),
        "status": status.map(status_names).unwrap_or_default(),
        "choices": choices(value),
    })
}

/// An enumeration's options; `[]` for anything else.
fn choices(value: &Property) -> Vec<String> {
    match value {
        Property::Enumeration(values, _) => values.clone(),
        _ => Vec::new(),
    }
}
