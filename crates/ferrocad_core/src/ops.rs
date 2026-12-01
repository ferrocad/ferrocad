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

use crate::{Document, ObjectId, Property, present};
use crate::geometry::{Placement, Rotation, Vector3};
use serde_json::Value;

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
    set_property_value(document, object, property, &Value::String(text.to_string()))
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

/// A typed value as the doorway carries it: plain JSON for scalars and lists, with a
/// tagged object for the few Python values that are not JSON (`FreeCAD.Vector`, a
/// `Placement`, a link to a document object).
///
/// This is the **one** place a value is interpreted against a property's type: an
/// array on an `App::PropertyEnumeration` sets its choices, the same array on an
/// `App::PropertyFloatList` is the list, and the same array on an `App::PropertyColorList`
/// is one RGBA colour. A binding only has to turn its interpreter's values into this
/// shape (and back); it must not re-derive the rules.
///
/// `set_property_text` is the same path with a JSON string, so the editor-text and the
/// typed routes cannot disagree.
pub fn value_to_property(current: &Property, value: &Value) -> Result<Property, String> {
    match value {
        // A plain string is editor text: the shared `present::coerce` rules (a bare
        // number on a length keeps its unit, an enumeration value must be offered).
        Value::String(text) => present::coerce(current, text),
        Value::Bool(flag) => present::coerce(current, if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            // An integer on an enumeration selects by index; everything else is text.
            if let Property::Enumeration(choices, _) = current {
                if let Some(index) = number.as_u64() {
                    let index = index as usize;
                    return choices
                        .get(index)
                        .map(|_| Property::Enumeration(choices.clone(), index))
                        .ok_or_else(|| "enumeration index out of range".to_string());
                }
            }
            present::coerce(current, &number.to_string())
        }
        Value::Array(items) => list_to_property(current, items),
        Value::Object(map) => tagged_to_property(current, map),
        Value::Null => Err("cannot assign None to a property".to_string()),
    }
}

fn list_to_property(current: &Property, items: &[Value]) -> Result<Property, String> {
    match current {
        // A list of strings on an enumeration sets its allowed values.
        Property::Enumeration(..) => Ok(Property::Enumeration(strings(items)?, 0)),
        Property::FloatList(_) => Ok(Property::FloatList(numbers(items)?)),
        Property::IntegerList(_) => Ok(Property::IntegerList(integers(items)?)),
        Property::StringList(_) => Ok(Property::StringList(strings(items)?)),
        Property::BoolList(_) => items
            .iter()
            .map(|item| item.as_bool().ok_or_else(|| "expected a list of booleans".to_string()))
            .collect::<Result<_, _>>()
            .map(Property::BoolList),
        Property::ColorList(_) => Ok(Property::ColorList(colors(items)?)),
        Property::Vector(_) => Ok(Property::Vector(vector(items)?)),
        Property::VectorList(_) => items
            .iter()
            .map(|item| item.as_array().ok_or_else(|| "expected a list of vectors".to_string()).and_then(|v| vector(v)))
            .collect::<Result<_, _>>()
            .map(Property::VectorList),
        Property::LinkList(_) => Ok(Property::LinkList(links(items)?)),
        Property::LinkSubList(_) => Ok(Property::LinkSubList(
            items.iter().map(link_sub).collect::<Result<_, _>>()?,
        )),
        // `(object, [subnames])`, the tuple a script assigns to a `PropertyLinkSub`.
        Property::LinkSub(_, _) => {
            if items.len() != 2 {
                return Err("a link-sub is (object, [subnames])".to_string());
            }
            let name = link_name(&items[0])?;
            let subs = strings(
                items[1]
                    .as_array()
                    .ok_or_else(|| "a link-sub's second item is a list".to_string())?,
            )?;
            Ok(Property::LinkSub(name, subs))
        }
        Property::Link(_) => Ok(Property::Link(link_name(
            items
                .first()
                .ok_or_else(|| "a link needs an object".to_string())?,
        )?)),
        other => Err(format!("{} cannot be set from a list", other.type_name())),
    }
}

fn tagged_to_property(
    current: &Property,
    map: &serde_json::Map<String, Value>,
) -> Result<Property, String> {
    match map.get("$").and_then(Value::as_str) {
        Some("vector") => Ok(Property::Vector(vector(
            map.get("v")
                .and_then(Value::as_array)
                .ok_or_else(|| "a vector needs three components".to_string())?,
        )?)),
        Some("placement") => {
            let base = vector(
                map.get("base")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "a placement needs a base".to_string())?,
            )?;
            let rotation = map
                .get("rotation")
                .and_then(Value::as_array)
                .ok_or_else(|| "a placement needs a rotation".to_string())?;
            if rotation.len() != 4 {
                return Err("a rotation is four quaternion components".to_string());
            }
            let mut q = [0.0; 4];
            for (slot, item) in q.iter_mut().zip(rotation) {
                *slot = item
                    .as_f64()
                    .ok_or_else(|| "a rotation is four numbers".to_string())?;
            }
            Ok(Property::Placement(Placement {
                base,
                rotation: Rotation {
                    q,
                    raw_axis: None,
                },
            }))
        }
        Some("shape") => {
            let id = map
                .get("id")
                .and_then(Value::as_u64)
                .ok_or_else(|| "a shape handle needs an id".to_string())?;
            let registered = crate::shapes::get(id)
                .ok_or_else(|| format!("no shape handle {id}"))?;
            match current {
                Property::Extension(existing) => {
                    // A handle is typed: a shape is not a shape-list, and a mesh is not a
                    // shape. Compare the payload types, not the ids.
                    if existing.type_name() != registered.type_name() {
                        return Err(format!(
                            "handle {id} holds {}, but this property holds {}",
                            registered.type_name(),
                            existing.type_name()
                        ));
                    }
                    Ok(Property::Extension(registered))
                }
                other => Err(format!("{} does not hold a shape", other.type_name())),
            }
        }
        Some("object") => {
            let name = map
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "a link names an object".to_string())?
                .to_string();
            let subs = match map.get("subs").and_then(Value::as_array) {
                Some(subs) => strings(subs)?,
                None => Vec::new(),
            };
            Ok(match current {
                Property::Link(_) if subs.is_empty() => Property::Link(name),
                Property::LinkList(_) => Property::LinkList(vec![name]),
                _ => Property::LinkSub(name, subs),
            })
        }
        other => Err(format!("unknown value tag {other:?}")),
    }
}

fn numbers(items: &[Value]) -> Result<Vec<f64>, String> {
    items
        .iter()
        .map(|item| {
            item.as_f64()
                .ok_or_else(|| "expected a list of numbers".to_string())
        })
        .collect()
}

fn integers(items: &[Value]) -> Result<Vec<i64>, String> {
    items
        .iter()
        .map(|item| {
            item.as_i64()
                .ok_or_else(|| "expected a list of integers".to_string())
        })
        .collect()
}

fn strings(items: &[Value]) -> Result<Vec<String>, String> {
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| "expected a list of strings".to_string())
        })
        .collect()
}

fn vector(items: &[Value]) -> Result<Vector3, String> {
    if items.len() != 3 {
        return Err("a vector has three components".to_string());
    }
    let components = numbers(items)?;
    Ok(Vector3::new(components[0], components[1], components[2]))
}

/// A colour list: `[r, g, b, a]` is one colour; `[[r, g, b, a], …]` is a list.
fn colors(items: &[Value]) -> Result<Vec<[f64; 4]>, String> {
    let one = |items: &[Value]| -> Result<[f64; 4], String> {
        if items.len() != 4 {
            return Err("a colour is four components".to_string());
        }
        let components = numbers(items)?;
        Ok([components[0], components[1], components[2], components[3]])
    };
    match items.first() {
        Some(Value::Array(_)) => items.iter().map(|item| one(item.as_array().map(Vec::as_slice).unwrap_or_default())).collect(),
        _ => Ok(vec![one(items)?]),
    }
}

fn link_name(value: &Value) -> Result<String, String> {
    match value {
        Value::String(name) => Ok(name.clone()),
        Value::Object(map) if map.get("$").and_then(Value::as_str) == Some("object") => map
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "a link names an object".to_string()),
        _ => Err("expected a link".to_string()),
    }
}

fn links(items: &[Value]) -> Result<Vec<String>, String> {
    items.iter().map(link_name).collect()
}

fn link_sub(value: &Value) -> Result<(String, Vec<String>), String> {
    match value {
        Value::Array(items) if items.len() == 2 => {
            let name = link_name(&items[0])?;
            let subs = match &items[1] {
                Value::Array(subs) => strings(subs)?,
                Value::Null => Vec::new(),
                _ => return Err("a link-sub's second item is a list".to_string()),
            };
            Ok((name, subs))
        }
        other => {
            let name = link_name(other)?;
            Ok((name, Vec::new()))
        }
    }
}

/// Set an object's property (or its `Label`) from a typed value, answering the shown
/// value. This is the one write path: `set_property_text` is it with a JSON string.
pub fn set_property_value(
    document: &mut Document,
    object: &str,
    property: &str,
    value: &Value,
) -> Result<String, String> {
    let id = document
        .get_by_name(object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    if property == LABEL {
        let text = match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        document.set_label(id, &text);
        return Ok(text);
    }
    let current = document
        .object(id)
        .and_then(|row| row.properties.get(property))
        .cloned()
        .ok_or_else(|| format!("{object} has no property {property:?}"))?;
    let value = value_to_property(&current, value)?;
    let shown = present::format(&value);
    document.set_property(id, property, value)?;
    Ok(shown)
}

/// A property as a read carries it — the inverse of [`value_to_property`].
///
/// Scalars and lists are plain JSON; a vector, a placement, a quantity and a link carry a
/// tag, because JSON has no object for them. Like the write side, this is the **one**
/// place a `Property` becomes a value; a binding only rebuilds its own Python objects from
/// the tagged JSON.
pub fn property_to_value(value: &Property) -> Value {
    use serde_json::json;
    match value {
        Property::String(text) | Property::FileIncluded(text) | Property::PythonObject(text) => {
            json!(text)
        }
        Property::Bool(flag) => json!(flag),
        Property::Integer(number) => json!(number),
        Property::Float(number) => json!(number),
        Property::Quantity(quantity) => json!({ "$": "quantity", "text": quantity.user_string() }),
        Property::FloatList(values) => json!(values),
        Property::IntegerList(values) => json!(values),
        Property::StringList(values) => json!(values),
        Property::BoolList(values) => json!(values),
        Property::Enumeration(values, index) => {
            json!(values.get(*index).cloned().unwrap_or_default())
        }
        Property::ColorList(colors) => json!(colors),
        Property::Vector(vector) => json!({ "$": "vector", "v": [vector.x, vector.y, vector.z] }),
        Property::VectorList(vectors) => json!(
            vectors
                .iter()
                .map(|v| json!({ "$": "vector", "v": [v.x, v.y, v.z] }))
                .collect::<Vec<_>>()
        ),
        Property::Placement(placement) => {
            let q = placement.rotation.q;
            json!({
                "$": "placement",
                "base": [placement.base.x, placement.base.y, placement.base.z],
                "rotation": [q[0], q[1], q[2], q[3]],
            })
        }
        Property::Link(name) => json!({ "$": "object", "name": name }),
        Property::LinkSub(name, subs) => json!({ "$": "object", "name": name, "subs": subs }),
        Property::LinkList(names) => json!(
            names
                .iter()
                .map(|name| json!({ "$": "object", "name": name }))
                .collect::<Vec<_>>()
        ),
        Property::LinkSubList(items) => json!(
            items
                .iter()
                .map(|(name, subs)| json!([{ "$": "object", "name": name }, subs]))
                .collect::<Vec<_>>()
        ),
        // A shape/extension is the kernel's: the binding hands over a handle, not a
        // value. A value the script assigned from a handle is still in the registry, so
        // reading it back answers the same id; a shape the kernel built is a new
        // identity and answers `null`.
        Property::Extension(value) => match crate::shapes::id_of(value) {
            Some(id) => shape_handle(id, value.data().shape_type()),
            None => Value::Null,
        },
        other => json!(present::format(other)),
    }
}

/// The value a **script-facing** typed read answers.
///
/// The same as [`property_to_value`] except for an extension: a shape is handed out as
/// a handle of its **own**, minted here. The document keeps the value it stored (and
/// the id that value was assigned under), so a script that releases one wrapper cannot
/// invalidate a later `obj.Shape` — which is what makes `Shape.__del__` safe.
///
/// A host that builds its own objects from the value (the bindings' native `Shape`)
/// keeps [`property_to_value`]: its answer costs no registry entry, and nothing would
/// release one.
pub fn property_to_handle_value(property: &Property) -> Value {
    match property {
        Property::Extension(value) => {
            let kind = value.data().shape_type();
            let id = crate::shapes::insert(value.clone());
            shape_handle(id, kind)
        }
        other => property_to_value(other),
    }
}

/// A shape handle value, carrying the topological kind when the extension knows it.
///
/// `shapeType` lets a facade choose `Part.Face`/`Part.Wire`/… from the handle itself,
/// so wrapping a sub-shape costs no extra doorway call. An extension that is not a
/// shape (or a host with no kernel) omits it and the facade falls back to `Shape`.
fn shape_handle(id: u64, shape_type: Option<&str>) -> Value {
    use serde_json::json;
    match shape_type {
        Some(kind) => json!({ "$": "shape", "id": id, "shapeType": kind }),
        None => json!({ "$": "shape", "id": id }),
    }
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
    fn a_typed_value_means_what_the_property_type_says() {
        use serde_json::json;
        let Property::Enumeration(choices, _) =
            value_to_property(
                &Property::Enumeration(vec![], 0),
                &json!(["Shaded", "ShadedWithEdges"]),
            )
            .unwrap()
        else {
            panic!("a list of strings sets an enumeration's choices")
        };
        assert_eq!(choices, vec!["Shaded", "ShadedWithEdges"]);
        assert_eq!(
            value_to_property(
                &Property::Enumeration(choices, 0),
                &json!("ShadedWithEdges"),
            )
            .unwrap(),
            Property::Enumeration(vec!["Shaded".into(), "ShadedWithEdges".into()], 1)
        );

        // The same array is a colour list on a colour, a float list on a float list.
        assert_eq!(
            value_to_property(
                &Property::ColorList(vec![[1.0; 4]]),
                &json!([[0.3, 0.34, 0.4, 1.0]]),
            )
            .unwrap(),
            Property::ColorList(vec![[0.3, 0.34, 0.4, 1.0]])
        );
        assert_eq!(
            value_to_property(&Property::FloatList(vec![]), &json!([1.0, 2.0, 3.0])).unwrap(),
            Property::FloatList(vec![1.0, 2.0, 3.0])
        );

        // Tagged values carry what JSON cannot: a vector, a placement, a link.
        assert_eq!(
            value_to_property(
                &Property::Vector(Vector3::zero()),
                &json!({ "$": "vector", "v": [1.0, 2.0, 3.0] }),
            )
            .unwrap(),
            Property::Vector(Vector3::new(1.0, 2.0, 3.0))
        );
        assert_eq!(
            value_to_property(
                &Property::LinkSub(String::new(), Vec::new()),
                &json!([{ "$": "object", "name": "Polyline" }, []]),
            )
            .unwrap(),
            Property::LinkSub("Polyline".into(), Vec::new())
        );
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
