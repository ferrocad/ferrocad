//! The document mutations, written once over a [`Document`].
//!
//! The JSON doorway (`ferrocad_doc_api`, which re-exports this module as its `ops`) and
//! the desktop's PyO3 `Document` reach the **same** `ferrocad_core` registry handle —
//! `PyDocument.inner` is a [`DocumentHandle`], exactly what the registry stores. The
//! operations they offer must therefore not be written twice: this module is the once.
//! Each function performs the core mutation and reports the same outcome and the same
//! absent-object error, and leaves the transaction/recompute/event **policy** to its
//! caller:
//!
//! - the doorway opens one transaction per verb, recomputes, and announces its
//!   `DocumentEvent`s;
//! - the desktop binding opens the caller's transaction (`begin_transaction_if_pending`)
//!   and fires its typed object slots (`slotCreatedObject`, …).
//!
//! It lives in `ferrocad_core` rather than `ferrocad_doc_api` because both bindings
//! already depend on the core, and the App-only `ferrocad_py` extension must not pull
//! the shell/graphics seam just to share these functions (see the edition rules in
//! `contracts/editions.json`).
//!
//! Nothing here reads the process-wide registry; a caller supplies the document it
//! already holds, so a desktop document that is not the active one is still served by
//! the same code.

use crate::geometry::Vector3;
use crate::{Document, ObjectId, Property, present};

/// The one property name that is a document-object field, not a property row.
pub const LABEL: &str = "Label";

/// A requested property on a create: editor text for a property the type already has,
/// or a declaration of a new one (what `obj.addProperty(...)` does).
pub enum Wanted {
    /// Editor text for an existing property.
    Set(String),
    /// A property the workbench declares, with its type and optional initial value.
    Declare {
        type_id: String,
        value: Option<String>,
        group: String,
        doc: String,
    },
}

/// Add an object under the document's naming rules, answering its id.
///
/// `duplicate_labels` is FreeCAD's `BaseApp/Preferences/Document/DuplicateLabels`: when
/// set, the label stays the requested text even if another object has it. `name` is the
/// requested internal name; an empty one asks for FreeCAD's default (`Box`, `Box001`, …).
pub fn add_object(
    document: &mut Document,
    type_id: &str,
    name: &str,
    duplicate_labels: bool,
) -> ObjectId {
    document.add_object_with(name, type_id, duplicate_labels)
}

/// Add an object and apply `wanted` properties, inside the caller's transaction.
///
/// A fresh object is touched so a create with no properties still draws, and the answer
/// is its final name and the properties written. `Label` is a rename, not a property row.
pub fn create(
    document: &mut Document,
    type_id: &str,
    name: &str,
    duplicate_labels: bool,
    wanted: &[(String, Wanted)],
) -> Result<(String, Vec<String>), String> {
    let id = add_object(document, type_id, name, duplicate_labels);
    // `add_object` leaves `must_execute` false; a create with no properties would
    // otherwise draw nothing.
    document.touch(id, false);
    let mut applied = Vec::new();
    for (property, wanted) in wanted {
        match wanted {
            Wanted::Set(text) => {
                // `Label` is the object's user-visible name, not a property-container
                // entry; a create with a label is a rename beside the property writes.
                if property == LABEL {
                    document.set_label(id, text);
                    applied.push(property.clone());
                    continue;
                }
                let current = document
                    .object(id)
                    .and_then(|object| object.properties.get(property))
                    .cloned()
                    .ok_or_else(|| format!("{type_id} has no property {property:?}"))?;
                document.set_property(id, property, present::coerce(&current, text)?)?;
            }
            Wanted::Declare {
                type_id: property_type,
                value,
                group,
                doc,
            } => {
                let default = crate::property_types::default_for(property_type)
                    .ok_or_else(|| format!("unknown property type {property_type:?}"))?;
                document.add_property(
                    id,
                    property,
                    default.clone(),
                    crate::prop_status::NONE,
                    group,
                    doc,
                )?;
                if let Some(text) = value {
                    document.set_property(id, property, present::coerce(&default, text)?)?;
                }
            }
        }
        applied.push(property.clone());
    }
    let name = document
        .object(id)
        .map(|object| object.name.clone())
        .unwrap_or_default();
    Ok((name, applied))
}

/// Remove the object named `name`, or the reason it is absent.
///
/// An absent name is an error rather than a silent no-op: a script that deletes by name
/// is asking whether the name existed, and FreeCAD raises `ValueError` here.
pub fn remove_object(document: &mut Document, name: &str) -> Result<ObjectId, String> {
    let id = document.get_by_name(name).ok_or_else(|| absent(name))?;
    if document.remove_object(id) {
        Ok(id)
    } else {
        Err(absent(name))
    }
}

fn absent(name: &str) -> String {
    format!("no object named '{name}'")
}

/// Set an object's property (or its `Label`) from editor text, answering the shown value.
///
/// The coercion is `ferrocad_core::present`, the same rules the property pane and the
/// JSON doorway use, so a bare number on a quantity keeps its unit and an enumeration
/// entry outside the allowed set is refused.
pub fn set_property_text(
    document: &mut Document,
    object: &str,
    property: &str,
    text: &str,
) -> Result<String, String> {
    let id = document
        .get_by_name(object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    if property == LABEL {
        document.set_label(id, text);
        return Ok(text.to_string());
    }
    let current = document
        .object(id)
        .and_then(|row| row.properties.get(property))
        .cloned()
        .ok_or_else(|| format!("{object} has no property {property:?}"))?;
    let value = present::coerce(&current, text)?;
    let shown = present::format(&value);
    document.set_property(id, property, value)?;
    Ok(shown)
}

/// Recompute the document, answering the ids that executed.
pub fn recompute(document: &mut Document) -> Result<Vec<ObjectId>, String> {
    document.recompute()
}

/// The names of `ids`, in order, skipping any object the recompute removed.
pub fn names(document: &Document, ids: &[ObjectId]) -> Vec<String> {
    ids.iter()
        .filter_map(|id| document.object(*id))
        .map(|object| object.name.clone())
        .collect()
}

/// Add a property to an existing object (`obj.addProperty(...)`).
pub fn declare_property(
    document: &mut Document,
    object: &str,
    type_id: &str,
    name: &str,
    group: &str,
    doc: &str,
    status: u32,
) -> Result<(), String> {
    let id = document
        .get_by_name(object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    let default = match type_id {
        // Upstream's `PropertyVectorDistance` is a `Vector` whose components carry
        // distance units; core groups it with the scalar unit types, so build it here.
        "App::PropertyVectorDistance" => Property::Vector(Vector3::zero()),
        _ => crate::property_types::default_for(type_id)
            .ok_or_else(|| format!("'{type_id}' is not a property type"))?,
    };
    document.add_property(id, name, default, status, group, doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed() -> Document {
        let mut document = Document::new();
        document.add_object("Box", "Part::Box");
        document
    }

    #[test]
    fn remove_object_reports_an_absent_name() {
        let mut document = boxed();
        assert!(remove_object(&mut document, "Box").is_ok());
        assert!(document.get_by_name("Box").is_none());
        assert_eq!(
            remove_object(&mut document, "Box"),
            Err("no object named 'Box'".to_string())
        );
    }

    #[test]
    fn set_property_text_coerces_and_reports_the_shown_value() {
        let mut document = Document::new();
        let id = document.add_object("W", "App::FeatureTest");
        assert_eq!(
            set_property_text(&mut document, "W", "Distance", "5").unwrap(),
            "5 mm"
        );
        assert_eq!(
            set_property_text(&mut document, "W", "Label", "Renamed").unwrap(),
            "Renamed"
        );
        assert_eq!(document.object(id).unwrap().label, "Renamed");
        assert!(set_property_text(&mut document, "W", "Nope", "1").is_err());
        assert!(set_property_text(&mut document, "Missing", "Float", "1").is_err());
    }


    #[test]
    fn declare_property_adds_it_with_its_type_default() {
        let mut document = Document::new();
        document.add_object("Box", "Part::Feature");
        declare_property(
            &mut document,
            "Box",
            "App::PropertyEnumeration",
            "DisplayMode",
            "Part",
            "How it is drawn",
            0,
        )
        .unwrap();
        assert!(matches!(
            document.object(0).unwrap().properties.get("DisplayMode"),
            Some(Property::Enumeration(..))
        ));
        assert!(declare_property(&mut document, "Box", "Nope", "X", "", "", 0).is_err());
    }
}
