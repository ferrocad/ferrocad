//! Where a shape's accumulated [`Lineage`] lives.
//!
//! Lineage is deliberately **not** a field on [`Shape`](crate::Shape): the final
//! topological naming solution is not settled, so this module is the single place
//! that decides where a shape's element map is kept. Everything else names four
//! functions — [`attach`], [`get`], [`forget`] and [`len`] — so a later design can
//! replace the storage, or move the map onto the shape, without touching producers
//! or the doorway.
//!
//! A key is the backend's `shape_hash` (shapes that are `is_same` hash alike),
//! computed by the caller. `Shape` is `Send` but not `Sync`, so the table is a
//! [`Mutex`] whose read clones the lineage out, not a `RwLock`.
//!
//! Two limits are deliberate and belong to the open design rather than here:
//!
//! - the table never evicts, so a long session holds one entry per shape an
//!   operation produced (that retention is what lets a name survive a rebuild);
//! - a shape copied into a new TShape gets a new key, so lineage does not follow a
//!   `copy` — carrying it across a copy needs the naming policy, which is exactly
//!   what the unsettled solution will decide.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::Lineage;

fn table() -> &'static Mutex<HashMap<u64, Lineage>> {
    static TABLE: OnceLock<Mutex<HashMap<u64, Lineage>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record `lineage` under the shape identity `key`.
pub fn attach(key: u64, lineage: Lineage) {
    if let Ok(mut entries) = table().lock() {
        entries.insert(key, lineage);
    }
}

/// The lineage recorded under `key`, if any.
pub fn get(key: u64) -> Option<Lineage> {
    table()
        .lock()
        .ok()
        .and_then(|entries| entries.get(&key).cloned())
}

/// Drop the lineage recorded under `key`.
pub fn forget(key: u64) {
    if let Ok(mut entries) = table().lock() {
        entries.remove(&key);
    }
}

/// How many shapes currently carry a lineage (diagnostics and tests).
pub fn len() -> usize {
    table().lock().map(|entries| entries.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{attach, forget, get};
    use crate::Lineage;

    #[test]
    fn a_lineage_travels_by_key_and_can_be_dropped() {
        let key = 0x5eed_0001;
        attach(key, Lineage::default());
        assert!(get(key).is_some());
        forget(key);
        assert!(get(key).is_none());
    }
}
