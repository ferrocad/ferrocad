//! A property value as the JSON doorway carries it.
//!
//! This is the one place a `serde_json::Value` is interpreted against a property's
//! type: an array on an `App::PropertyEnumeration` sets its choices, the same array on
//! an `App::PropertyFloatList` is the list, and the same array on an
//! `App::PropertyColorList` is one RGBA colour. A binding only has to turn its
//! interpreter's values into this shape (and back); it must not re-derive the rules.
//!
//! The typed, text-based writes live in `ferrocad_core::ops`; this module is the JSON
//! layer above them. A string write delegates to `core::ops::set_property_text`, so a
//! `"5"` from a script and `"5"` typed into the property pane take exactly one path.
//!
//! `$`-tagged objects (`{"$": "vector"}`, `{"$": "placement"}`, `{"$": "object"}`,
//! `{"$": "quantity"}`) are the values JSON cannot express. A `{"$": "shape"}` handle
//! names an entry in [`crate::handles`].

use ferrocad_core::geometry::{Placement, Rotation, Vector3};
use ferrocad_core::{Document, Property, present};
use serde_json::Value;

use crate::handles;

/// A typed value as the doorway carries it.
///
/// `set_property_text` in `ferrocad_core` is the same path with a JSON string, so the
/// editor-text and the typed routes cannot disagree.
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
            .map(|item| {
                item.as_bool()
                    .ok_or_else(|| "expected a list of booleans".to_string())
            })
            .collect::<Result<_, _>>()
            .map(Property::BoolList),
        Property::ColorList(_) => Ok(Property::ColorList(colors(items)?)),
        Property::Vector(_) => Ok(Property::Vector(vector(items)?)),
        Property::VectorList(_) => items
            .iter()
            .map(|item| {
                vector_value(item).ok_or_else(|| "expected a list of vectors".to_string())
            })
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
        Some(tag) => handle_to_property(current, tag, map),
        None => Err("a value object needs a `$` tag".to_string()),
    }
}

/// A typed handle: the property's extension declares its wire tag.
///
/// Two checks, both required: the envelope's `$` tag must be the tag the stored
/// extension declares, and the parked value's `type_name` must match the property's.
/// So a mesh handle on a `Part::PropertyPartShape` (or a shape handle on a Mesh
/// property) is a clear error, not a silent type change.
fn handle_to_property(
    current: &Property,
    tag: &str,
    map: &serde_json::Map<String, Value>,
) -> Result<Property, String> {
    let Property::Extension(existing) = current else {
        return Err(format!(
            "{} does not hold a {tag} handle",
            current.type_name()
        ));
    };
    let id = map
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("a {tag} handle needs an id"))?;
    if existing.data().tag() != Some(tag) {
        return Err(format!(
            "handle {id} is tagged {tag:?}, but this property holds {:?}",
            existing
                .data()
                .tag()
                .unwrap_or("an extension with no handle tag")
        ));
    }
    let registered = handles::get(id).ok_or_else(|| format!("no {tag} handle {id}"))?;
    if existing.type_name() != registered.type_name() {
        return Err(format!(
            "handle {id} holds {}, but this property holds {}",
            registered.type_name(),
            existing.type_name()
        ));
    }
    Ok(Property::Extension(registered))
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

/// A vector as a list item: a raw `[x, y, z]` or the tagged `{"$": "vector"}` form
/// the shared Python facade produces.
fn vector_value(item: &Value) -> Option<Vector3> {
    if let Some(items) = item.as_array() {
        return vector(items).ok();
    }
    let map = item.as_object()?;
    if map.get("$")?.as_str()? != "vector" {
        return None;
    }
    vector(map.get("v")?.as_array()?)
        .ok()
}

/// A colour list: `[r, g, b, a]` is one colour; `[[r, g, b, a], …]` is a list.
fn colors(items: &[Value]) -> Result<Vec<[f64; 4]>, String> {
    let one = |items: &[Value]| -> Result<[f64; 4], String> {
        if items.len() != 4 {
            return Err("a colour is four components".to_string());
        }
        let components = numbers(items)?;
        Ok([
            components[0],
            components[1],
            components[2],
            components[3],
        ])
    };
    match items.first() {
        Some(Value::Array(_)) => items
            .iter()
            .map(|item| one(item.as_array().map(Vec::as_slice).unwrap_or_default()))
            .collect(),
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
/// value.
///
/// A JSON string is editor text, so it delegates to `ferrocad_core::ops::set_property_text`
/// — one `LABEL` rule and one `present::coerce` for both routes. Every other value goes
/// through [`value_to_property`] and the same `present::format` the core write reports.
pub fn set_property_value(
    document: &mut Document,
    object: &str,
    property: &str,
    value: &Value,
) -> Result<String, String> {
    if let Value::String(text) = value {
        return ferrocad_core::ops::set_property_text(document, object, property, text);
    }
    let id = document
        .get_by_name(object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    if property == ferrocad_core::ops::LABEL {
        let text = value.to_string();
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
        Property::Vector(vector) => {
            json!({ "$": "vector", "v": [vector.x, vector.y, vector.z] })
        }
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
        Property::Extension(value) => match handles::id_of(value) {
            Some(id) => handle_value(id, value.data().tag(), value.data().meta()),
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
            let id = handles::insert(value.clone());
            handle_value(id, value.data().tag(), value.data().meta())
        }
        other => property_to_value(other),
    }
}

/// A handle value, tagged by the extension and carrying its metadata.
///
/// A Part shape is `{"$": "shape", "id": N, "shapeType": "Solid"}`; a Mesh is
/// `{"$": "mesh", "id": N}`. An extension with no tag cannot be named as a handle
/// and reads as `null` (the same answer a kernel-built value gives).
fn handle_value(id: u64, tag: Option<&str>, meta: Vec<(&'static str, String)>) -> Value {
    let Some(tag) = tag else {
        return Value::Null;
    };
    let mut object = serde_json::Map::new();
    object.insert("$".to_string(), Value::String(tag.to_string()));
    object.insert("id".to_string(), Value::from(id));
    for (key, value) in meta {
        object.insert(key.to_string(), Value::String(value));
    }
    Value::Object(object)
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::fmt;
    use std::sync::{Mutex, MutexGuard};

    use ferrocad_core::geometry::Vector3;
    use ferrocad_core::{ExtensionData, ExtensionValue, Property};
    use serde_json::{Value, json};

    use super::{property_to_value, value_to_property};
    use crate::handles;

    /// The registry is process-wide; these tests take turns with it.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// A stand-in for a module's shape value.
    #[derive(Clone, Debug)]
    struct Handle(u32);

    impl ExtensionData for Handle {
        fn type_name(&self) -> &str {
            "Test::PropertyShape"
        }
        fn tag(&self) -> Option<&'static str> {
            Some("shape")
        }
        fn clone_box(&self) -> Box<dyn ExtensionData> {
            Box::new(self.clone())
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn eq(&self, other: &dyn ExtensionData) -> bool {
            other
                .as_any()
                .downcast_ref::<Handle>()
                .is_some_and(|other| other.0 == self.0)
        }
        fn save(&self) -> Vec<u8> {
            self.0.to_le_bytes().to_vec()
        }
        fn debug(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "Handle({})", self.0)
        }
    }

    /// A module value of another type, to prove a handle is typed.
    #[derive(Clone, Debug)]
    struct Mesh;

    impl ExtensionData for Mesh {
        fn type_name(&self) -> &str {
            "Test::PropertyMesh"
        }
        fn tag(&self) -> Option<&'static str> {
            Some("mesh")
        }
        fn clone_box(&self) -> Box<dyn ExtensionData> {
            Box::new(self.clone())
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn eq(&self, other: &dyn ExtensionData) -> bool {
            other.as_any().downcast_ref::<Mesh>().is_some()
        }
        fn save(&self) -> Vec<u8> {
            Vec::new()
        }
        fn debug(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "Mesh")
        }
    }

    fn extension(value: Handle) -> Property {
        Property::Extension(ExtensionValue::new(Box::new(value)))
    }

    #[test]
    fn a_typed_value_means_what_the_property_type_says() {
        let Property::Enumeration(choices, _) = value_to_property(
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
    fn a_handle_is_assigned_and_read_back() {
        let _guard = serial();
        handles::clear();
        let id = handles::insert(ExtensionValue::new(Box::new(Handle(7))));

        let assigned = value_to_property(&extension(Handle(0)), &json!({ "$": "shape", "id": id }))
            .expect("the handle is assigned");
        assert_eq!(
            property_to_value(&assigned),
            json!({ "$": "shape", "id": id }),
            "the property answers the handle it was assigned"
        );
        let Property::Extension(value) = &assigned else {
            panic!("a shape property is an extension");
        };
        assert_eq!(handles::id_of(value), Some(id), "the clone keeps the handle");
        handles::clear();
    }

    #[test]
    fn a_handle_is_refused_when_it_is_unknown_or_the_wrong_kind() {
        let _guard = serial();
        handles::clear();
        let id = handles::insert(ExtensionValue::new(Box::new(Handle(7))));

        let unknown = value_to_property(&extension(Handle(0)), &json!({ "$": "shape", "id": 999 }))
            .expect_err("an unknown handle is refused");
        assert!(unknown.contains("no shape handle 999"), "{unknown}");

        let mesh = Property::Extension(ExtensionValue::new(Box::new(Mesh)));
        let wrong = value_to_property(&mesh, &json!({ "$": "shape", "id": id }))
            .expect_err("a mesh property does not take a shape");
        assert!(
            wrong.contains("shape") && wrong.contains("mesh"),
            "{wrong}"
        );

        let number = value_to_property(&Property::Float(1.0), &json!({ "$": "shape", "id": id }))
            .expect_err("a float property does not take a shape");
        assert!(number.contains("does not hold a shape"), "{number}");
        handles::clear();
    }

    #[test]
    fn a_mesh_handle_is_tagged_and_assigned() {
        let _guard = serial();
        handles::clear();
        let id = handles::insert(ExtensionValue::new(Box::new(Mesh)));
        let property = Property::Extension(ExtensionValue::new(Box::new(Mesh)));

        let assigned = value_to_property(&property, &json!({ "$": "mesh", "id": id }))
            .expect("the mesh handle is assigned");
        assert_eq!(
            property_to_value(&assigned),
            json!({ "$": "mesh", "id": id }),
            "a mesh property answers a mesh handle, not a shape one"
        );
        handles::clear();
    }

    #[test]
    fn a_handle_type_must_match_under_the_same_tag() {
        let _guard = serial();
        handles::clear();

        #[derive(Clone, Debug)]
        struct Other;
        impl ExtensionData for Other {
            fn type_name(&self) -> &str {
                "Test::OtherShape"
            }
            fn tag(&self) -> Option<&'static str> {
                Some("shape")
            }
            fn clone_box(&self) -> Box<dyn ExtensionData> {
                Box::new(self.clone())
            }
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn eq(&self, other: &dyn ExtensionData) -> bool {
                other.as_any().downcast_ref::<Other>().is_some()
            }
            fn save(&self) -> Vec<u8> {
                Vec::new()
            }
            fn debug(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "Other")
            }
        }

        let id = handles::insert(ExtensionValue::new(Box::new(Other)));
        let wrong = value_to_property(&extension(Handle(0)), &json!({ "$": "shape", "id": id }))
            .expect_err("the same tag with a different type is refused");
        assert!(
            wrong.contains("Test::OtherShape") && wrong.contains("Test::PropertyShape"),
            "{wrong}"
        );
        handles::clear();
    }

    #[test]
    fn a_shape_the_registry_never_held_reads_as_null() {
        let _guard = serial();
        handles::clear();
        assert_eq!(
            property_to_value(&extension(Handle(3))),
            Value::Null,
            "a kernel-built shape has no script handle"
        );
    }
}
