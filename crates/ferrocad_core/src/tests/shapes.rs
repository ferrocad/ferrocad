//! The shape-handle registry and the `{"$": "shape", "id": N}` property value.
//!
//! The cross-engine contract (`contracts/python-api/part_api.py`) covers the happy path
//! with a real kernel. These use a stand-in module value, so core's rules — typed
//! handles, an unknown id, a value the registry never held — are tested without OCCT.

use std::any::Any;
use std::fmt;
use std::sync::{Mutex, MutexGuard};

use serde_json::{Value, json};

use crate::{ExtensionData, ExtensionValue, Property, ops, shapes};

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
fn a_handle_is_assigned_and_read_back() {
    let _guard = serial();
    shapes::clear();
    let id = shapes::insert(ExtensionValue::new(Box::new(Handle(7))));

    let assigned = ops::value_to_property(&extension(Handle(0)), &json!({ "$": "shape", "id": id }))
        .expect("the handle is assigned");
    assert_eq!(
        ops::property_to_value(&assigned),
        json!({ "$": "shape", "id": id }),
        "the property answers the handle it was assigned"
    );
    let Property::Extension(value) = &assigned else {
        panic!("a shape property is an extension");
    };
    assert_eq!(shapes::id_of(value), Some(id), "the clone keeps the handle");
    shapes::clear();
}

#[test]
fn a_handle_is_refused_when_it_is_unknown_or_the_wrong_kind() {
    let _guard = serial();
    shapes::clear();
    let id = shapes::insert(ExtensionValue::new(Box::new(Handle(7))));

    let unknown = ops::value_to_property(&extension(Handle(0)), &json!({ "$": "shape", "id": 999 }))
        .expect_err("an unknown handle is refused");
    assert!(unknown.contains("no shape handle 999"), "{unknown}");

    let mesh = Property::Extension(ExtensionValue::new(Box::new(Mesh)));
    let wrong = ops::value_to_property(&mesh, &json!({ "$": "shape", "id": id }))
        .expect_err("a mesh property does not take a shape");
    assert!(
        wrong.contains("Test::PropertyMesh") && wrong.contains("Test::PropertyShape"),
        "{wrong}"
    );

    let number = ops::value_to_property(&Property::Float(1.0), &json!({ "$": "shape", "id": id }))
        .expect_err("a float property does not take a shape");
    assert!(number.contains("does not hold a shape"), "{number}");
    shapes::clear();
}

#[test]
fn a_shape_the_registry_never_held_reads_as_null() {
    let _guard = serial();
    shapes::clear();
    assert_eq!(
        ops::property_to_value(&extension(Handle(3))),
        Value::Null,
        "a kernel-built shape has no script handle"
    );
}
