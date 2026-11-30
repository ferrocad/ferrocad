//! Handles for values a script owns but the document does not.
//!
//! A kernel shape cannot cross a JSON doorway: the doorway speaks values, and a
//! `TopoDS_Shape` is not one. The geometry doorway (`ferrocad_part::geometry`)
//! therefore parks each result here and passes an id — `{"$": "shape", "id": 7}` —
//! so a script can hold a shape, ask it for measures, and hand it back.
//!
//! The entry is an [`ExtensionValue`], the same opaque payload a
//! `Property::Extension` holds (a Part shape property is one). Keeping the registry
//! in core is what lets an id become a property value later without core naming the
//! kernel: core only moves the boxed value around; `ferrocad_part` is the only crate
//! that knows what is inside.
//!
//! The registry is process-wide and sits beside the document registry: one host, one
//! set of handles. Ids start at 1, so `0` can mean "none" anywhere a handle travels.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::extension::ExtensionValue;

/// A handle into the shape registry.
pub type ShapeId = u64;

struct Registry {
    next: ShapeId,
    values: HashMap<ShapeId, ExtensionValue>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        Mutex::new(Registry {
            next: 1,
            values: HashMap::new(),
        })
    })
}

fn lock() -> std::sync::MutexGuard<'static, Registry> {
    registry().lock().unwrap_or_else(|error| error.into_inner())
}

/// Park `value` and return its handle.
///
/// The registry never reuses an id within a process: a script that released a shape
/// and then asks about the old id gets "no shape", not somebody else's geometry.
pub fn insert(value: ExtensionValue) -> ShapeId {
    let mut registry = lock();
    let id = registry.next;
    registry.next += 1;
    registry.values.insert(id, value);
    id
}

/// A clone of the value behind `id`.
///
/// Cloning is cheap for the payloads the registry holds (a Part shape clone shares its
/// geometry handle), and it is what a property assignment needs.
pub fn get(id: ShapeId) -> Option<ExtensionValue> {
    lock().values.get(&id).cloned()
}

/// The handle `value` is registered under, if it is in the table.
///
/// A document stores a **clone** of the value assigned to it, and `ExtensionValue`
/// equality is the payload's own (for a Part shape: the handle's identity), so the
/// clone answers the same id. A shape the kernel rebuilt is a new identity and has no
/// handle; the reader then answers `null`, as it did before handles existed.
pub fn id_of(value: &ExtensionValue) -> Option<ShapeId> {
    let registry = lock();
    registry
        .values
        .iter()
        .find(|(_, registered)| *registered == value)
        .map(|(id, _)| *id)
}

/// Run `f` on the value behind `id`, or return `None` when the handle is unknown.
///
/// The registry lock is held for the duration: the values are `Send` but not `Sync`
/// (a kernel handle need not be thread-safe on its own — the document's lock provides
/// that), so the value cannot be handed out by reference. The doorway is a
/// script-facing table, not a hot path, and its queries are kernel work anyway.
pub fn with<T>(id: ShapeId, f: impl FnOnce(&ExtensionValue) -> T) -> Option<T> {
    let registry = lock();
    registry.values.get(&id).map(f)
}

/// Drop the value behind `id`. Returns whether the handle existed.
pub fn remove(id: ShapeId) -> bool {
    lock().values.remove(&id).is_some()
}

/// How many handles are live.
pub fn len() -> usize {
    lock().values.len()
}

/// Forget every handle.
///
/// For tests and for a host that tears its session down; a running host has no reason
/// to call it.
pub fn clear() {
    let mut registry = lock();
    registry.values.clear();
    registry.next = 1;
}
