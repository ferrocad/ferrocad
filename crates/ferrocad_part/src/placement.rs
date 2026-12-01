//! The `setPlacement` geometry verb: relocate a shape by a whole placement.
//!
//! Item 5 of the record is the placed shape: geometry plus a rigid placement. A
//! placement is `base` and a quaternion `rotation`, and the script doorway already
//! carries one as `{"$": "placement", "base": [x, y, z], "rotation": [w, x, y, z]}`.
//! This is the write side, so a caller can hand a shape back under the placement it
//! saved instead of replaying `translate` and `rotate`.
//!
//! Like every other geometry verb, it answers a new handle rather than mutating the
//! handle it was given, so a failed relocation leaves the original parked.

use ferrocad_types::{Placement, Rotation};
use serde_json::Value;

use crate::geometry::{
    backend, handle_id, handle_of_shape_placed, placement_of, shape_by_id, vector,
};

/// Move `request["shape"]` by `request["placement"]`, answering the new handle.
pub(crate) fn set_placement(request: &Value) -> Result<Value, String> {
    // The placement is request-level JSON, so it is read before a handle is resolved
    // and before a kernel is asked for anything.
    let placement = parse_placement(request)?;
    let id = handle_id(request, "shape")?;
    let shape = shape_by_id(id)?;
    // `setPlacement` is absolute: undo the handle's recorded placement, then apply the
    // new one, so a later `placement` reads exactly what the caller set.
    let delta = placement.compose(&placement_of(id).inverse());
    let moved = backend()?
        .relocate(&shape, &delta)
        .map_err(|error| format!("setPlacement failed: {error}"))?;
    Ok(handle_of_shape_placed(moved, placement))
}

/// The `{"$": "placement", "base": …, "rotation": …}` value a request carries.
fn parse_placement(request: &Value) -> Result<Placement, String> {
    let placement = request
        .get("placement")
        .filter(|value| value.get("$").and_then(Value::as_str) == Some("placement"))
        .ok_or_else(|| "request has no `placement`".to_string())?;
    let base = placement
        .get("base")
        .ok_or_else(|| "a placement needs a base".to_string())?;
    let base = vector(base)?;
    let rotation = placement
        .get("rotation")
        .and_then(Value::as_array)
        .ok_or_else(|| "a placement needs a rotation".to_string())?;
    if rotation.len() != 4 {
        return Err("a rotation is four numbers".to_string());
    }
    let mut q = [0.0; 4];
    for (slot, item) in q.iter_mut().zip(rotation) {
        *slot = item
            .as_f64()
            .ok_or_else(|| "a rotation is four numbers".to_string())?;
    }
    Ok(Placement::new(base, Rotation { q, raw_axis: None }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::set_placement;

    #[test]
    fn a_request_without_a_placement_is_refused() {
        let error = set_placement(&json!({ "call": "setPlacement" })).unwrap_err();
        assert!(error.contains("placement"), "unexpected error: {error}");
    }
}
