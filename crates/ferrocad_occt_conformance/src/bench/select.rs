//! Geometric selection helpers.
//!
//! Positional `ElementRef` names (`Edge7`) are stable only until the next edit,
//! so a benchmark case names an edge by its endpoints or by a sampled point.

use ferrocad_geom::{ElementKind, ElementRef, GeometryBackend, Shape};
use ferrocad_types::Vector3;

use super::StepResult;

/// The edges of `shape`, in kernel order.
pub(crate) fn edges(backend: &dyn GeometryBackend, shape: &Shape) -> Vec<ElementRef> {
    backend.elements(shape, ElementKind::Edge)
}

/// The start and end vertices of a bounded edge.
pub(crate) fn endpoints(backend: &dyn GeometryBackend, edge: &Shape) -> Option<(Vector3, Vector3)> {
    let first = backend.edge_first_vertex(edge).ok()?;
    let last = backend.edge_last_vertex(edge).ok()?;
    Some((backend.vertex_point(&first)?, backend.vertex_point(&last)?))
}

/// A point at the middle of an edge's parameter range.
pub(crate) fn sample(backend: &dyn GeometryBackend, edge: &Shape) -> Option<Vector3> {
    let (first, last) = backend.edge_parameter_range(edge).ok()?;
    if !first.is_finite() || !last.is_finite() || last <= first {
        return None;
    }
    backend
        .edge_value_at(edge, first + 0.5 * (last - first))
        .ok()
}

/// The edge that runs between `a` and `b` (in either orientation).
pub(crate) fn edge_between(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    a: Vector3,
    b: Vector3,
    tol: f64,
) -> Result<ElementRef, StepResult> {
    for edge in edges(backend, shape) {
        if let Some((first, last)) = endpoints(backend, &edge.shape) {
            let forward = first.distance(&a) <= tol && last.distance(&b) <= tol;
            let reverse = first.distance(&b) <= tol && last.distance(&a) <= tol;
            if forward || reverse {
                return Ok(edge);
            }
        }
    }
    Err(StepResult::fail(format!(
        "no edge from ({:.4}, {:.4}, {:.4}) to ({:.4}, {:.4}, {:.4})",
        a.x, a.y, a.z, b.x, b.y, b.z
    )))
}

/// The faces of `shape`, in kernel order.
pub(crate) fn faces(backend: &dyn GeometryBackend, shape: &Shape) -> Vec<ElementRef> {
    backend.elements(shape, ElementKind::Face)
}

/// The first planar face whose centroid and outward normal satisfy `predicate`.
pub(crate) fn face_where<F>(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    mut predicate: F,
) -> Option<ElementRef>
where
    F: FnMut(Vector3, Vector3) -> bool,
{
    faces(backend, shape).into_iter().find(|face| {
        match (
            backend.center_of_mass(&face.shape),
            backend.planar_normal(&face.shape),
        ) {
            (Some(centroid), Some(normal)) => predicate(centroid, normal),
            _ => false,
        }
    })
}

/// The first edge whose sampled midpoint satisfies `predicate`.
pub(crate) fn edge_where<F>(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    mut predicate: F,
) -> Option<ElementRef>
where
    F: FnMut(Vector3) -> bool,
{
    edges(backend, shape)
        .into_iter()
        .find(|edge| match sample(backend, &edge.shape) {
            Some(point) => predicate(point),
            None => false,
        })
}

/// Every edge of `shape` whose minimum distance to `target` is within `tol`.
/// This is how an intersection curve (`section`) is found on a boolean result.
/// Reserved for the N-03 intersection fillet; the current N-03 downstream uses
/// a through-hole while the fillet is deferred.
#[allow(dead_code)]
pub(crate) fn edges_near_shape(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    target: &Shape,
    tol: f64,
) -> Vec<ElementRef> {
    edges(backend, shape)
        .into_iter()
        .filter(|edge| match backend.dist_to_shape(&edge.shape, target) {
            Ok(distance) => distance.distance <= tol,
            Err(_) => false,
        })
        .collect()
}

/// Every edge whose sampled midpoint satisfies `predicate`.
pub(crate) fn edges_where<F>(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    mut predicate: F,
) -> Vec<ElementRef>
where
    F: FnMut(Vector3) -> bool,
{
    edges(backend, shape)
        .into_iter()
        .filter(|edge| match sample(backend, &edge.shape) {
            Some(point) => predicate(point),
            None => false,
        })
        .collect()
}
