//! The shape arena the product WIT guest hands out.
//!
//! A `ShapeHandle` is an id into this table; dropping the handle clears its slot.
//! Ids are never reused, so a stale handle cannot observe an unrelated shape.
//!
//! This is deliberately separate from [`crate::kernel_abi`]: the product WIT
//! component must not compile the raw `alloc`/`invoke` transport or its wire crate
//! (`ferrocad_occt_wasm_abi`). The raw guest keeps its own arena in `kernel_abi`,
//! which is gated behind the `raw-abi` feature.

use std::sync::Mutex;

use ferrocad_geom::Shape;

/// The opaque shape arena. `None` marks a dropped id; ids are never reused so a
/// stale host handle cannot observe an unrelated shape.
static SHAPES: Mutex<Vec<Option<Shape>>> = Mutex::new(Vec::new());

fn arena() -> std::sync::MutexGuard<'static, Vec<Option<Shape>>> {
    SHAPES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn insert(shape: Shape) -> u32 {
    let mut shapes = arena();
    shapes.push(Some(shape));
    (shapes.len() - 1) as u32
}

pub(crate) fn get(id: u32) -> Option<Shape> {
    arena()
        .get(id as usize)
        .and_then(|slot| slot.as_ref())
        .cloned()
}

pub(crate) fn drop_shape(id: u32) {
    if let Some(slot) = arena().get_mut(id as usize) {
        *slot = None;
    }
}
