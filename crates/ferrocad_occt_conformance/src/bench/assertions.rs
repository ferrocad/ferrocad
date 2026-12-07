//! The reusable assertions tier 2 shares: analytic mass, tight bounds, a
//! closed/manifold display mesh, STEP entity preservation, and a STEP
//! round-trip. Every tolerance the benchmark knows lives here.

use std::collections::{BTreeMap, HashMap};

use ferrocad_geom::{GeometryBackend, Shape, Tessellation, TessellationOptions};
use ferrocad_types::Vector3;

use super::{StepResult, step_from_error};

/// The linear deflection the mesh assertion tessellates with.
const MESH_DEFLECTION: f64 = 0.05;

/// The analytic volume of `shape` is `expected` within `abs_tol` (mm³).
pub(crate) fn volume_is(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    expected: f64,
    abs_tol: f64,
) -> StepResult {
    match backend.mass_properties(shape) {
        None => StepResult::unsupported(),
        Some(mass) => {
            let delta = (mass.volume - expected).abs();
            if delta <= abs_tol {
                StepResult::pass()
            } else {
                StepResult::fail(format!(
                    "volume {:.6} mm^3, expected {:.6} (|delta| {:.6} > {:.6})",
                    mass.volume, expected, delta, abs_tol
                ))
            }
        }
    }
}

/// The total surface area of `shape` is `expected` within `abs_tol` (mm²).
pub(crate) fn area_is(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    expected: f64,
    abs_tol: f64,
) -> StepResult {
    match backend.mass_properties(shape) {
        None => StepResult::unsupported(),
        Some(mass) => {
            let delta = (mass.area - expected).abs();
            if delta <= abs_tol {
                StepResult::pass()
            } else {
                StepResult::fail(format!(
                    "area {:.6} mm^2, expected {:.6} (|delta| {:.6} > {:.6})",
                    mass.area, expected, delta, abs_tol
                ))
            }
        }
    }
}

/// The tight bounds of `shape` are `min..max` within `tol` on every axis.
pub(crate) fn bounds_are(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    min: Vector3,
    max: Vector3,
    tol: f64,
) -> StepResult {
    let bounds = backend
        .optimal_bounds(shape, false, false)
        .or_else(|| backend.bounds(shape));
    match bounds {
        None => StepResult::unsupported(),
        Some((lo, hi)) => {
            let dmin = lo.distance(&min);
            let dmax = hi.distance(&max);
            if dmin <= tol && dmax <= tol {
                StepResult::pass()
            } else {
                StepResult::fail(format!(
                    "bounds ({:.6}, {:.6}, {:.6})..({:.6}, {:.6}, {:.6}), expected ({:.6}, {:.6}, {:.6})..({:.6}, {:.6}, {:.6})",
                    lo.x, lo.y, lo.z, hi.x, hi.y, hi.z, min.x, min.y, min.z, max.x, max.y, max.z,
                ))
            }
        }
    }
}

/// The shape's bounds lie inside the box `min..max` (with `tol` slack on every
/// side). Unlike [`bounds_are`], this does not pin the exact extent.
pub(crate) fn bounds_within(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    min: Vector3,
    max: Vector3,
    tol: f64,
) -> StepResult {
    let bounds = backend
        .optimal_bounds(shape, false, false)
        .or_else(|| backend.bounds(shape));
    match bounds {
        None => StepResult::unsupported(),
        Some((lo, hi)) => {
            let inside = lo.x >= min.x - tol
                && lo.y >= min.y - tol
                && lo.z >= min.z - tol
                && hi.x <= max.x + tol
                && hi.y <= max.y + tol
                && hi.z <= max.z + tol;
            if inside {
                StepResult::pass()
            } else {
                StepResult::fail(format!(
                    "bounds ({:.4}, {:.4}, {:.4})..({:.4}, {:.4}, {:.4}) are outside ({:.4}, {:.4}, {:.4})..({:.4}, {:.4}, {:.4})",
                    lo.x, lo.y, lo.z, hi.x, hi.y, hi.z, min.x, min.y, min.z, max.x, max.y, max.z,
                ))
            }
        }
    }
}

/// The shape is a closed, manifold display mesh: no boundary edges, and (unless
/// `allow_non_manifold`) no edge shared by more than two triangles.
///
/// The tessellation is f32 and duplicates vertices per face, so the triangles
/// are welded across faces with a scale-derived tolerance. The tolerance must
/// stay above f32 rounding at the model scale and below the smallest feature;
/// a case whose smallest feature is that small (B-02's 1e-5 sliver) skips this
/// assertion instead of reporting a false failure.
pub(crate) fn closed_manifold(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    allow_non_manifold: bool,
) -> StepResult {
    let mesh = match welded_mesh(backend, shape) {
        Ok(mesh) => mesh,
        Err(step) => return step,
    };
    if mesh.has_border_edges() {
        return StepResult::fail(format!(
            "the display mesh has boundary edges ({} points, {} facets)",
            mesh.count_points(),
            mesh.count_facets()
        ));
    }
    if !allow_non_manifold && mesh.has_non_manifolds() {
        return StepResult::fail(format!(
            "the display mesh has non-manifold edges ({} points, {} facets)",
            mesh.count_points(),
            mesh.count_facets()
        ));
    }
    StepResult::pass()
}

/// The welded display mesh has at most `max` connected components (the outer
/// surface plus one per internal cavity).
pub(crate) fn components_at_most(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    max: usize,
) -> StepResult {
    match welded_mesh(backend, shape) {
        Ok(mesh) => {
            let count = mesh.count_components();
            if count <= max {
                StepResult::note(format!("the display mesh has {count} component(s)"))
            } else {
                StepResult::fail(format!(
                    "the display mesh has {count} components, expected at most {max}"
                ))
            }
        }
        Err(step) => step,
    }
}

fn welded_mesh(
    backend: &dyn GeometryBackend,
    shape: &Shape,
) -> Result<ferrocad_mesh::Mesh, StepResult> {
    let tessellation =
        match backend.tessellate(shape, &TessellationOptions::absolute(MESH_DEFLECTION)) {
            Ok(tessellation) => tessellation,
            Err(error) => return Err(step_from_error(backend, &error)),
        };
    if tessellation.triangles.is_empty() {
        return Err(StepResult::fail("the tessellation produced no triangles"));
    }
    let parts = grouped_parts(&tessellation);
    let diagonal = diagonal(&tessellation.positions);
    let weld = (1e-6 * diagonal).max(1e-4);
    ferrocad_mesh::Mesh::from_segmented_facets(&parts, weld)
        .map_err(|error| StepResult::fail(format!("mesh weld failed: {error}")))
}

/// `shape` passes `is_valid` (`BRepCheck_Analyzer`).
pub(crate) fn valid(backend: &dyn GeometryBackend, shape: &Shape) -> StepResult {
    if backend.is_valid(shape) {
        StepResult::pass()
    } else {
        StepResult::fail("the shape fails is_valid")
    }
}

/// `shape` reports `is_closed` (no free boundary).
pub(crate) fn is_closed(backend: &dyn GeometryBackend, shape: &Shape) -> StepResult {
    match backend.is_closed(shape) {
        Ok(true) => StepResult::pass(),
        Ok(false) => StepResult::fail("the shape reports is_closed == false"),
        Err(error) => step_from_error(backend, &error),
    }
}

/// The edit removed at least `min_delta` mm³, so a no-op cannot pass as a
/// successful downstream operation.
pub(crate) fn volume_decreased(
    backend: &dyn GeometryBackend,
    before: &Shape,
    after: &Shape,
    min_delta: f64,
) -> StepResult {
    let before = match backend.mass_properties(before) {
        Some(mass) => mass.volume,
        None => return StepResult::fail("no volume before the edit"),
    };
    let after = match backend.mass_properties(after) {
        Some(mass) => mass.volume,
        None => return StepResult::fail("no volume after the edit"),
    };
    let delta = before - after;
    if delta >= min_delta {
        StepResult::pass()
    } else {
        StepResult::fail(format!(
            "the edit removed {delta:.6} mm^3, expected at least {min_delta}"
        ))
    }
}

/// The edit added at least `min_delta` mm² of surface. A shell with openings is
/// a thin wall, so its `mass_properties` volume is the enclosed volume rather
/// than the material volume; the area is the reliable signal that the inner
/// faces were added.
pub(crate) fn area_increased(
    backend: &dyn GeometryBackend,
    before: &Shape,
    after: &Shape,
    min_delta: f64,
) -> StepResult {
    let before = match backend.mass_properties(before) {
        Some(mass) => mass.area,
        None => return StepResult::fail("no area before the edit"),
    };
    let after = match backend.mass_properties(after) {
        Some(mass) => mass.area,
        None => return StepResult::fail("no area after the edit"),
    };
    let delta = after - before;
    if delta >= min_delta {
        StepResult::pass()
    } else {
        StepResult::fail(format!(
            "the edit added {delta:.6} mm^2, expected at least {min_delta}"
        ))
    }
}

/// The edit added at least `min_delta` mm³ (a fused thread or boss adds material).
pub(crate) fn volume_increased(
    backend: &dyn GeometryBackend,
    before: &Shape,
    after: &Shape,
    min_delta: f64,
) -> StepResult {
    let before = match backend.mass_properties(before) {
        Some(mass) => mass.volume,
        None => return StepResult::fail("no volume before the edit"),
    };
    let after = match backend.mass_properties(after) {
        Some(mass) => mass.volume,
        None => return StepResult::fail("no volume after the edit"),
    };
    let delta = after - before;
    if delta >= min_delta {
        StepResult::pass()
    } else {
        StepResult::fail(format!(
            "the edit added {delta:.6} mm^3, expected at least {min_delta}"
        ))
    }
}

/// The exported STEP text contains every `required` entity name and none of the
/// `forbidden` ones (a silent downgrade to `B_SPLINE_SURFACE_WITH_KNOTS` is a
/// failure).
pub(crate) fn step_entities(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    required: &[&str],
    forbidden: &[&str],
) -> StepResult {
    let step = match backend.step_bytes(shape) {
        Ok(step) => step,
        Err(error) => return step_from_error(backend, &error),
    };
    let text = String::from_utf8_lossy(&step);
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|entity| !text.contains(entity))
        .collect();
    let downgraded: Vec<&str> = forbidden
        .iter()
        .copied()
        .filter(|entity| text.contains(entity))
        .collect();
    if missing.is_empty() && downgraded.is_empty() {
        StepResult::pass()
    } else {
        StepResult::fail(format!(
            "STEP entities: missing {missing:?}, forbidden present {downgraded:?}"
        ))
    }
}

/// Export `shape` to STEP, re-import it, and check it is valid (and, when
/// given, that its volume is preserved within `expected_volume.1`).
pub(crate) fn step_round_trips(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    expected_volume: Option<(f64, f64)>,
) -> StepResult {
    let step = match backend.step_bytes(shape) {
        Ok(step) => step,
        Err(error) => return step_from_error(backend, &error),
    };
    let reimported = match backend.from_step_bytes(&step) {
        Ok(shape) => shape,
        Err(error) => return step_from_error(backend, &error),
    };
    if !backend.is_valid(&reimported) {
        return StepResult::fail("the re-imported shape fails is_valid");
    }
    if let Some((expected, tol)) = expected_volume {
        match backend.mass_properties(&reimported) {
            Some(mass) if (mass.volume - expected).abs() <= tol => {}
            Some(mass) => {
                return StepResult::fail(format!(
                    "round-trip volume {:.6} mm^3, expected {:.6} (|delta| {:.6} > {:.6})",
                    mass.volume,
                    expected,
                    (mass.volume - expected).abs(),
                    tol
                ));
            }
            None => return StepResult::fail("no mass properties after the STEP round-trip"),
        }
    }
    StepResult::pass()
}

/// Group a tessellation's triangles by part id, each group with its own compact
/// point array. Keeping the groups separate lets the weld see the shared
/// boundary vertices across faces.
fn grouped_parts(tessellation: &Tessellation) -> Vec<(Vec<Vector3>, Vec<[u32; 3]>)> {
    let mut groups: BTreeMap<u32, Vec<[u32; 3]>> = BTreeMap::new();
    let triangle_count = tessellation.triangles.len() / 3;
    for triangle in 0..triangle_count {
        let part = tessellation
            .triangle_parts
            .get(triangle)
            .copied()
            .unwrap_or(0);
        let facet = [
            tessellation.triangles[3 * triangle],
            tessellation.triangles[3 * triangle + 1],
            tessellation.triangles[3 * triangle + 2],
        ];
        groups.entry(part).or_default().push(facet);
    }

    let mut parts = Vec::with_capacity(groups.len());
    for (_part, facets) in groups {
        let mut remap: HashMap<u32, u32> = HashMap::new();
        let mut points: Vec<Vector3> = Vec::new();
        let mut welded = Vec::with_capacity(facets.len());
        for facet in facets {
            let mut out = [0u32; 3];
            for (slot, &index) in facet.iter().enumerate() {
                out[slot] = *remap.entry(index).or_insert_with(|| {
                    let position = tessellation.positions[index as usize];
                    points.push(Vector3::new(
                        f64::from(position[0]),
                        f64::from(position[1]),
                        f64::from(position[2]),
                    ));
                    (points.len() - 1) as u32
                });
            }
            welded.push(out);
        }
        parts.push((points, welded));
    }
    parts
}

fn diagonal(positions: &[[f32; 3]]) -> f64 {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for position in positions {
        for axis in 0..3 {
            let value = f64::from(position[axis]);
            if value < min[axis] {
                min[axis] = value;
            }
            if value > max[axis] {
                max[axis] = value;
            }
        }
    }
    if !min[0].is_finite() {
        return 1.0;
    }
    ((max[0] - min[0]).powi(2) + (max[1] - min[1]).powi(2) + (max[2] - min[2]).powi(2)).sqrt()
}
