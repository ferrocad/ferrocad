//! The OCCT implementation of [`ferrocad_geom::GeometryBackend`].
//!
//! First operations: [`make_box`](OcctBackend::make_box), fuse, cut, fillet and
//! place. Fuse/cut/common build a [`History`] from the sibling bridge's
//! `Modified`/`Generated`/`IsDeleted` for **both** operands and all three element
//! kinds the kernel reports (faces, edges, vertices), using the result's map of
//! the same kind to turn output sub-shapes into positional names. Each relation
//! also carries an [`ElementId`] (operand, kind, 1-based ordinal), so two operands
//! that both report a `Face1` remain distinguishable.
//!
//! Unchanged sub-shapes are deliberately **absent** from `modified`/`generated`:
//! an input that is neither modified, generated, nor deleted simply survives as
//! itself, and the mapper treats an unmapped, non-deleted input that way. (Verified
//! in `spikes/occt-history-rs`.) They are reported separately as `identity`
//! relations, and the result's own incidence graph adds `derived` naming steps, so
//! the reverse map names every result element upstream names.
//!
//! `cut` also reproduces upstream's compound policy
//! (`FCBRepAlgoAPI_BooleanOperation::Build`): a compound tool is flattened and
//! fused before the cut, and a compound base is cut child by child.

use cxx::UniquePtr;
use ferrocad_curves::{
    BezierCurve, Circle, EdgeCurve, Ellipse, Hyperbola, NurbsCurve, Parabola, Vector3,
};
use ferrocad_geom::{
    Bspline2dData, BsplineEdit, BsplineSurfaceData, Capabilities, Continuity, ElementId, ElementKind,
    ElementRef, FailureKind, GeomError, GeometryBackend, History, Lineage, MapVersion,
    MassProperties, OpResult, OperandId, PrincipalProperties, Shape, ShapeDistance, SurfaceData,
    SurfaceSpec, Tessellation, TessellationOptions, ToleranceKind, unsupported,
};
use ferrocad_types::{Matrix4, Placement};
use opencascade_sys as ffi;

use std::collections::BTreeSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use ffi::top_abs::TopAbs_Orientation;

use crate::surface_ops;
use ffi::top_abs::TopAbs_ShapeEnum;
use ffi::top_tools::TopTools_IndexedMapOfShape;
use ffi::top_tools::TopTools_ListOfShape;
use ffi::topo_ds::{TopoDS, TopoDS_Shape};

use crate::error::{OcctError, occt_exception};
use crate::history;
use crate::policy;
use crate::shape::{downcast, erase, erase_checked, find_index_same, new_map, sub_shape_map};
use crate::topology;

type Map = TopTools_IndexedMapOfShape;

/// A geometry kernel backed by OCCT.
#[derive(Debug, Default, Clone, Copy)]
pub struct OcctBackend;

impl OcctBackend {
    pub fn new() -> Self {
        OcctBackend
    }

    /// Name every face, edge and vertex of `shape` positionally.
    ///
    /// This is the element-map rule a *container* applies to itself: upstream's
    /// `TopoShape::makeElementCompound` calls `mapSubElement(shapes, op)`, which
    /// gives every sub-element of the compound a name although no operation
    /// related it to an input. A compound of two boxes therefore reports 52 names
    /// (2 × 26). The relation is an identity one — the name denotes the element it
    /// is — so it adds one reverse-map entry per element and no operand
    /// provenance.
    pub fn name_every_element(&self, shape: &Shape) -> History {
        let mut history = History::default();
        let Ok(occt) = downcast(shape) else {
            return history;
        };
        let guard = occt.borrow();
        let Some(inner) = guard.as_ref() else {
            return history;
        };
        // A default-constructed handle is non-null as a `UniquePtr` but holds a null
        // `TShape`; enumerating it would dereference that.
        if inner.IsNull() {
            return history;
        }
        for (kind, occt_kind) in HISTORY_KINDS {
            let map = sub_shape_map(inner, occt_kind);
            for ordinal in 1..=map.Extent() {
                let element = element_ref(kind, ordinal, map.FindKey(ordinal));
                history.push_identity(element.clone(), element);
            }
        }
        history
    }

    /// The element map a shape carries without an operation history.
    ///
    /// A **compound that holds a body** names its own sub-elements
    /// ([`name_every_element`](OcctBackend::name_every_element)), the mapping
    /// upstream's `makeElementCompound` performs. Every other shape carries none: a
    /// primitive and a single-body result are named by the operation that produced
    /// them, and a compound of lower elements (the wires a slice returns) is an
    /// internal container rather than a result body. When an operation does have a
    /// history, the caller folds that instead of this map.
    pub fn intrinsic_history(&self, shape: &Shape) -> Option<History> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if inner.IsNull() {
            return None;
        }
        if inner.ShapeType() != TopAbs_ShapeEnum::TopAbs_COMPOUND {
            return None;
        }
        let solids = sub_shape_map(inner, TopAbs_ShapeEnum::TopAbs_SOLID);
        if solids.Extent() == 0 {
            return None;
        }
        Some(self.name_every_element(shape))
    }

    /// Drop the dangling internal wires a fused region may carry. A wire other
    /// than the outer boundary that encloses no area is the trace of a cutter
    /// that terminated inside the face, not a hole; removing it leaves the
    /// region with a single clean boundary.
    fn without_dangling_wires(&self, shape: &Shape) -> Shape {
        let Ok(occt) = downcast(shape) else {
            return shape.clone();
        };
        let guard = occt.borrow();
        let Some(inner) = guard.as_ref() else {
            return shape.clone();
        };
        if !is_face(inner) {
            return shape.clone();
        }
        let wires = sub_shape_map(inner, TopAbs_ShapeEnum::TopAbs_WIRE);
        if wires.Extent() <= 1 {
            return shape.clone();
        }
        let Some(outer) = self.outer_wire(shape) else {
            return shape.clone();
        };
        let Ok(outer_occt) = downcast(&outer) else {
            return shape.clone();
        };
        let outer_guard = outer_occt.borrow();
        let Some(outer_inner) = outer_guard.as_ref() else {
            return shape.clone();
        };
        let outer_index = find_index_same(&wires, outer_inner);

        // A wire bounds an area only when it encloses a region on its own; probe
        // each one and count the ones that do not.
        let area = |shape: &Shape| {
            self.mass_properties(shape)
                .map(|mass| mass.area)
                .unwrap_or(0.0)
        };
        let mut dangling = 0;
        for index in 1..=wires.Extent() {
            if index == outer_index {
                continue;
            }
            let wire = erase(wires.FindKey(index));
            let enclosed = {
                let Ok(wire_occt) = downcast(&wire) else {
                    return shape.clone();
                };
                let wire_guard = wire_occt.borrow();
                let Some(wire_inner) = wire_guard.as_ref() else {
                    return shape.clone();
                };
                match crate::shape_ops::split_wire_into_faces(wire_inner).as_ref() {
                    Some(enclosed) => {
                        let faces = sub_shape_map(enclosed, TopAbs_ShapeEnum::TopAbs_FACE);
                        (1..=faces.Extent())
                            .map(|face| area(&erase(faces.FindKey(face))))
                            .sum::<f64>()
                    }
                    None => 0.0,
                }
            };
            if enclosed <= 1e-9 {
                dangling += 1;
            }
        }
        // Real holes must be kept; only a face whose extra wires are all
        // dangling can be rebuilt from its outer boundary alone.
        if dangling == 0 || dangling != wires.Extent() - 1 {
            return shape.clone();
        }
        let Ok(cleaned) = self.make_face(&[outer]) else {
            return shape.clone();
        };
        let cleaned_area = area(&cleaned);
        let original_area = area(shape);
        if cleaned_area > 0.0
            && (cleaned_area - original_area).abs() <= 1e-9 * original_area.max(1.0)
        {
            cleaned
        } else {
            shape.clone()
        }
    }

    /// A B-spline edge from explicit poles, weights, unique knots and
    /// multiplicities (`Part.BSplineCurve.buildFromPolesMultsKnots`).
    ///
    /// The [`GeometryBackend`] seam's `make_bspline_poles` only knows the uniform
    /// clamped/periodic form (its arguments are poles, degree and the periodic
    /// flag), so the general knot vector has no seam entry point. This is the
    /// kernel's own constructor, used by the Part curve binding when the user
    /// supplies knots and multiplicities.
    #[allow(clippy::too_many_arguments)]
    pub fn make_bspline_poles_mults_knots(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
    ) -> Result<Shape, GeomError> {
        let mut coords = Vec::with_capacity(poles.len() * 3);
        for pole in poles {
            coords.extend_from_slice(&[pole.x, pole.y, pole.z]);
        }
        let Some(curve) = crate::curve::build(
            &coords,
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
        ) else {
            return Err(OcctError::NotDone {
                operation: "make_bspline_poles_mults_knots",
            }
            .into());
        };
        let curve = ffi::geom::new_HandleGeomCurve_from_HandleGeom_BSplineCurve(&curve);
        let mut make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_HandleGeomCurve(&curve);
        let edge = erase(ffi::topo_ds::cast_edge_to_shape(make.pin_mut().Edge()));
        if !make.IsDone() {
            return Err(OcctError::NotDone {
                operation: "make_bspline_poles_mults_knots",
            }
            .into());
        }
        Ok(edge)
    }

    /// The flattened state of the B-spline with the given poles, weights, knots
    /// and multiplicities, read back from OCCT (see
    /// [`make_bspline_poles_mults_knots`](Self::make_bspline_poles_mults_knots)).
    /// `None` when the arguments do not describe a valid curve.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_state(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
    ) -> Option<crate::curve::BsplineState> {
        let coords = flatten(poles);
        crate::curve::probe(
            &coords,
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
        )
    }

    /// The flattened state of the B-spline interpolating `points`
    /// (`Part.BSplineCurve.interpolate`), read back from OCCT. `None` when the
    /// interpolation fails.
    pub fn bspline_interpolated_state(
        &self,
        points: &[Vector3],
        periodic: bool,
    ) -> Option<crate::curve::BsplineState> {
        crate::curve::interpolated(&flatten(points), periodic)
    }

    /// The state of the same curve after `SetPeriodic`/`SetNotPeriodic`. `None`
    /// when the conversion is rejected.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_periodic_state(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        target_periodic: bool,
    ) -> Option<crate::curve::BsplineState> {
        crate::curve::set_periodic(
            &flatten(poles),
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
            target_periodic,
        )
    }

    /// `Geom_BSplineCurve::Resolution`: the parameter tolerance equivalent to
    /// `tolerance`. `None` when the curve cannot be built.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_resolution(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        tolerance: f64,
    ) -> Option<f64> {
        let resolution = crate::curve::resolution(
            &flatten(poles),
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
            tolerance,
        );
        resolution
    }

    /// `BSplineCurve.segment(u1, u2)`: the state of the curve restricted to
    /// `[u1, u2]` (`Geom_BSplineCurve::Segment`).
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_segment(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        u1: f64,
        u2: f64,
    ) -> Option<crate::curve::BsplineState> {
        crate::curve::segment(
            &flatten(poles),
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
            u1,
            u2,
        )
    }

    /// The point at parameter `u` on the B-spline with the given state
    /// (`BSplineCurve.value(u)`). `None` when the curve cannot be built or the
    /// parameter is outside its domain.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_point(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        u: f64,
    ) -> Option<Vector3> {
        crate::curve::bspline_point(
            &flatten(poles),
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
            u,
        )
    }

    /// A conic converted to a B-spline over `[first, last]`, flattened like
    /// [`bspline_state`](Self::bspline_state). `kind` is 2 for a circle and 3 for
    /// an ellipse; `x_axis` is the direction of parameter 0. With `nurbs` the
    /// exact rational conversion is used (`GeomConic::toNurbs`), otherwise the
    /// approximation of `GeomCurve::toBSpline`. `None` on failure.
    #[allow(clippy::too_many_arguments)]
    pub fn conic_spline_state(
        &self,
        kind: i32,
        center: Vector3,
        normal: Vector3,
        x_axis: Vector3,
        major: f64,
        minor: f64,
        first: f64,
        last: f64,
        nurbs: bool,
    ) -> Option<crate::curve::BsplineState> {
        crate::curve::conic_to_spline(kind, center, normal, x_axis, major, minor, first, last, nurbs)
    }

    /// The curve parameter of the closest point to `point`
    /// (`GeomAPI_ProjectPointOnCurve`, `GeometryCurve.parameter`). `None` when
    /// the projection fails.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_parameter(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        point: Vector3,
    ) -> Option<f64> {
        let parameter = crate::curve::parameter(
            &flatten(poles),
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
            point.x,
            point.y,
            point.z,
        );
        parameter
    }

    /// The state of the B-spline with knot `index` reduced to multiplicity `mult`
    /// (`Geom_BSplineCurve::RemoveKnot`). `None` when the removal is rejected.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_remove_knot_state(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        index: i32,
        mult: i32,
        tolerance: f64,
    ) -> Option<crate::curve::BsplineState> {
        crate::curve::remove_knot(
            &flatten(poles),
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
            index,
            mult,
            tolerance,
        )
    }

    /// The state of the B-spline approximating `points`
    /// (`GeomAPI_PointsToBSpline`), read back from OCCT. `None` when the
    /// approximation fails.
    pub fn bspline_approximated_state(
        &self,
        points: &[Vector3],
        degree_min: i32,
        degree_max: i32,
        tolerance: f64,
    ) -> Option<crate::curve::BsplineState> {
        crate::curve::approximated(&flatten(points), degree_min, degree_max, tolerance)
    }

    /// The state of the B-spline with `u` inserted up to multiplicity `mult`
    /// (`Geom_BSplineCurve::InsertKnot`). `None` when the insertion is rejected.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_insert_knot_state(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        u: f64,
        mult: i32,
        tolerance: f64,
    ) -> Option<crate::curve::BsplineState> {
        crate::curve::insert_knot(
            &flatten(poles),
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            check_rational,
            u,
            mult,
            tolerance,
        )
    }

    /// The state of the B-spline after one `Geom_BSplineCurve` mutator
    /// (`IncreaseDegree`, `IncreaseMultiplicity`, `IncrementMultiplicity`,
    /// `InsertKnots` or `SetKnot`). `None` when the curve cannot be built or OCCT
    /// rejects the edit.
    #[allow(clippy::too_many_arguments)]
    pub fn bspline_edit_state(
        &self,
        poles: &[Vector3],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        check_rational: bool,
        edit: &BsplineEdit,
    ) -> Option<crate::curve::BsplineState> {
        let coords = flatten(poles);
        match edit {
            BsplineEdit::IncreaseDegree { degree: target } => crate::curve::increase_degree(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *target,
            ),
            BsplineEdit::IncreaseMultiplicity {
                index,
                multiplicity,
            } => crate::curve::increase_multiplicity(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *index,
                *multiplicity,
            ),
            BsplineEdit::IncreaseMultiplicityRange {
                from_index,
                to_index,
                multiplicity,
            } => crate::curve::increase_multiplicity_range(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *from_index,
                *to_index,
                *multiplicity,
            ),
            BsplineEdit::IncrementMultiplicity {
                from_index,
                to_index,
                increment,
            } => crate::curve::increment_multiplicity(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *from_index,
                *to_index,
                *increment,
            ),
            BsplineEdit::InsertKnots {
                knots: inserted,
                multiplicities: inserted_mults,
                tolerance,
                add,
            } => crate::curve::insert_knots(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                inserted,
                inserted_mults,
                *tolerance,
                *add,
            ),
            BsplineEdit::SetKnot {
                index,
                value,
                multiplicity,
            } => crate::curve::set_knot(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *index,
                *value,
                *multiplicity,
            ),
            BsplineEdit::Segment { u1, u2 } => crate::curve::segment(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *u1,
                *u2,
            ),
            BsplineEdit::RemoveKnot {
                index,
                multiplicity,
                tolerance,
            } => crate::curve::remove_knot(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *index,
                *multiplicity,
                *tolerance,
            ),
            BsplineEdit::SetPeriodicity { periodic: target } => crate::curve::set_periodic(
                &coords,
                weights,
                knots,
                multiplicities,
                degree,
                periodic,
                check_rational,
                *target,
            ),
        }
    }

    /// The surface normal of `face` at `(u, v)` (`BRepLProp_SLProps` through
    /// upstream's `Part::Tools::getNormal`), with the face orientation applied.
    /// `None` where the normal is not defined.
    pub fn face_normal_at(&self, face: &Shape, u: f64, v: f64) -> Option<Vector3> {
        let occt = downcast(face).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        crate::curve::face_normal(ffi::topo_ds::TopoDS::Face(inner), u, v)
    }

    /// The two unit surface tangents at `(u, v)` (`TangentU`, `TangentV`).
    pub fn face_tangents_at(
        &self,
        face: &Shape,
        u: f64,
        v: f64,
    ) -> Option<(Vector3, Vector3)> {
        let occt = downcast(face).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        let raw = crate::curve::face_tangents(ffi::topo_ds::TopoDS::Face(inner), u, v);
        raw
    }

    /// The two partial derivatives of order `order` (1 or 2) at `(u, v)`.
    pub fn face_derivatives_at(
        &self,
        face: &Shape,
        u: f64,
        v: f64,
        order: i32,
    ) -> Option<(Vector3, Vector3)> {
        let occt = downcast(face).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        crate::curve::face_derivatives(ffi::topo_ds::TopoDS::Face(inner), u, v, order)
    }

    /// The `(min, max)` principal curvatures of a face at `(u, v)`.
    pub fn face_curvature_at(&self, face: &Shape, u: f64, v: f64) -> Option<(f64, f64)> {
        let occt = downcast(face).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        crate::curve::face_curvature(ffi::topo_ds::TopoDS::Face(inner), u, v)
    }

    /// Sample a wire into points (`Wire.discretize`, upstream's
    /// `BRepAdaptor_CompCurve` samplers). The modes are the same as
    /// [`GeometryBackend::edge_discretize`](ferrocad_geom::GeometryBackend::edge_discretize).
    #[allow(clippy::too_many_arguments)]
    pub fn wire_discretize(
        &self,
        wire: &Shape,
        mode: i32,
        value: f64,
        curvature: f64,
        minimum: i32,
        first: f64,
        last: f64,
    ) -> Result<Vec<Vector3>, GeomError> {
        let occt = downcast(wire)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null wire" })?;
        if !is_wire(inner) {
            return Err(OcctError::InvalidInput {
                what: "not a wire",
            }
            .into());
        }
        let points = crate::part_ops::wire_discretize(inner, mode, value, curvature, minimum, first, last);
        if points.is_empty() {
            return Err(OcctError::NotDone {
                operation: "wire_discretize",
            }
            .into());
        }
        Ok(points)
    }

    /// The untrimmed parameter bounds `(u1, u2, v1, v2)` of the surface behind a
    /// face (`Geom_Surface::Bounds`).
    pub fn face_surface_bounds(&self, face: &Shape) -> Option<(f64, f64, f64, f64)> {
        let occt = downcast(face).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        crate::curve::face_surface_bounds(ffi::topo_ds::TopoDS::Face(inner))
    }

    /// A face's surface periodicity as `(is_u_periodic, is_v_periodic, u_period,
    /// v_period)` (`Geom_Surface::IsUPeriodic` and friends). `None` when the shape
    /// is not a face or carries no surface.
    pub fn face_surface_periodicity(&self, face: &Shape) -> Option<(bool, bool, f64, f64)> {
        let occt = downcast(face).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        crate::curve::face_surface_periodicity(ffi::topo_ds::TopoDS::Face(inner))
    }

    /// The principal normal of an edge's curve at `parameter`.
    pub fn edge_normal_at(&self, edge: &Shape, parameter: f64) -> Option<Vector3> {
        let occt = downcast(edge).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_edge(inner) {
            return None;
        }
        crate::curve::edge_normal(ffi::topo_ds::TopoDS::Edge(inner), parameter)
    }

    /// The derivative of order `order` (1, 2 or 3) of an edge's curve.
    pub fn edge_derivatives_at(
        &self,
        edge: &Shape,
        parameter: f64,
        order: i32,
    ) -> Option<Vector3> {
        let occt = downcast(edge).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_edge(inner) {
            return None;
        }
        crate::curve::edge_derivatives(ffi::topo_ds::TopoDS::Edge(inner), parameter, order)
    }

    /// The curvature of an edge's curve at `parameter`.
    pub fn edge_curvature_at(&self, edge: &Shape, parameter: f64) -> Option<f64> {
        let occt = downcast(edge).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_edge(inner) {
            return None;
        }
        crate::curve::edge_curvature(ffi::topo_ds::TopoDS::Edge(inner), parameter)
    }

    /// The pcurve an edge has on a face, as a B-spline state (see
    /// [`SplineState`](ferrocad_part_py)) whose range is the edge's own.
    pub fn edge_pcurve_state(&self, edge: &Shape, face: &Shape) -> Option<crate::curve::BsplineState> {
        let edge = downcast(edge).ok()?;
        let face = downcast(face).ok()?;
        let edge = edge.borrow();
        let face = face.borrow();
        let state = crate::curve::edge_pcurve(edge.as_ref()?, face.as_ref()?);
        state
    }

    /// A 2-D B-spline lifted onto a surface as an edge: `poles` are `(u, v)`
    /// points, and the 3-D curve is the surface image of the pcurve
    /// (`BRepBuilderAPI_MakeEdge` with the pcurve/surface form).
    #[allow(clippy::too_many_arguments)]
    pub fn make_bspline2d_edge(
        &self,
        poles: &[(f64, f64)],
        weights: &[f64],
        knots: &[f64],
        multiplicities: &[i32],
        degree: i32,
        periodic: bool,
        surface: Option<&SurfaceSpec>,
        face: Option<&Shape>,
        range: Option<(f64, f64)>,
    ) -> Result<Shape, GeomError> {
        let mut coordinates = Vec::with_capacity(poles.len() * 2);
        for (u, v) in poles {
            coordinates.extend_from_slice(&[*u, *v]);
        }
        let owned_face = surface_face(face)?;
        let null_face = ffi::topo_ds::TopoDS_Face_new();
        let face_shape: &TopoDS_Shape = match &owned_face {
            Some(shape) => shape,
            None => ffi::topo_ds::cast_face_to_shape(&null_face),
        };
        let (first, last) = range.unwrap_or((0.0, 0.0));
        let edge = crate::curve::bspline2d_edge(
            &coordinates,
            weights,
            knots,
            multiplicities,
            degree,
            periodic,
            surface,
            face_shape,
            first,
            last,
            range.is_some(),
        );
        match edge.as_ref() {
            Some(edge) => Ok(erase(edge)),
            None => Err(OcctError::NotDone {
                operation: "make_bspline2d_edge",
            }
            .into()),
        }
    }

    /// An analytic 2-D curve lifted onto a surface as an edge, upstream's
    /// `Curve2dPy::toShape(surface)` for the non-B-spline forms.
    ///
    /// `planar_edge` is the exact `z = 0` edge the caller already builds for the
    /// same 2-D curve; the kernel turns its curve into the pcurve and builds the
    /// surface image. The B-spline form goes through
    /// [`Self::make_bspline2d_edge`] instead, which carries the control points
    /// across directly.
    pub fn curve2d_on_surface_edge(
        &self,
        planar_edge: &Shape,
        surface: Option<&SurfaceSpec>,
        face: Option<&Shape>,
    ) -> Result<Shape, GeomError> {
        let owned_face = surface_face(face)?;
        let null_face = ffi::topo_ds::TopoDS_Face_new();
        let face_shape: &TopoDS_Shape = match &owned_face {
            Some(shape) => shape,
            None => ffi::topo_ds::cast_face_to_shape(&null_face),
        };
        let edge = downcast(planar_edge)?;
        let guard = edge.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        let lifted = crate::curve::curve2d_on_surface(inner, surface, face_shape);
        match lifted.as_ref() {
            Some(shape) => Ok(erase(shape)),
            None => Err(OcctError::NotDone {
                operation: "curve2d_on_surface_edge",
            }
            .into()),
        }
    }

    /// The face triangulations in **double** precision, as flat positions and
    /// per-face triangle indices (upstream's `Shape.tessellate`).
    ///
    /// [`GeometryBackend::tessellate`] narrows to `f32` for the viewport; the
    /// Python API promises `Base.Vector` precision, so it reads the same
    /// `Poly_Triangulation` nodes here without narrowing.
    pub fn tessellate_points(
        &self,
        shape: &Shape,
        options: &TessellationOptions,
    ) -> Result<(Vec<[f64; 3]>, Vec<u32>), GeomError> {
        crate::topology::tessellate_points(shape, options)
    }

    /// Assemble `faces` into one shell with `BRep_Builder`, without judging or
    /// repairing it.
    fn assemble_shell(&self, faces: &[Shape]) -> Result<Shape, GeomError> {
        if faces.is_empty() {
            return Err(OcctError::InvalidInput {
                what: "a shell needs at least one face",
            }
            .into());
        }
        let mut shell = ffi::topo_ds::TopoDS_Shell_new();
        let builder = ffi::b_rep::BRep_Builder_new();
        let builder = ffi::b_rep::BRep_Builder_upcast_to_topods_builder(&builder);
        builder.MakeShell(shell.pin_mut());
        let mut shell = ffi::topo_ds::TopoDS_Shell_as_shape(shell);
        for face in faces {
            let occt = downcast(face)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null face" })?;
            if !is_face(inner) {
                return Err(OcctError::InvalidInput {
                    what: "a shell is made of faces",
                }
                .into());
            }
            builder.Add(shell.pin_mut(), inner);
        }
        Ok(erase(&shell))
    }
}

/// The owned surface face handed to the 2-D lifting bridges: `None` when the
/// caller passes an elementary surface spec instead.
fn surface_face(face: Option<&Shape>) -> Result<Option<UniquePtr<TopoDS_Shape>>, GeomError> {
    match face {
        Some(face) => {
            let occt = downcast(face)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null face" })?;
            Ok(Some(ffi::topo_ds::TopoDS_Shape_to_owned(inner)))
        }
        None => Ok(None),
    }
}

fn is_edge(shape: &TopoDS_Shape) -> bool {
    !shape.IsNull() && shape.ShapeType() == TopAbs_ShapeEnum::TopAbs_EDGE
}

fn is_wire(shape: &TopoDS_Shape) -> bool {
    !shape.IsNull() && shape.ShapeType() == TopAbs_ShapeEnum::TopAbs_WIRE
}

fn is_vertex(shape: &TopoDS_Shape) -> bool {
    !shape.IsNull() && shape.ShapeType() == TopAbs_ShapeEnum::TopAbs_VERTEX
}

fn is_face(shape: &TopoDS_Shape) -> bool {
    !shape.IsNull() && shape.ShapeType() == TopAbs_ShapeEnum::TopAbs_FACE
}

/// Whether `shape` has any geometry away from the axis through `center` along `axis`.
///
/// `revolve` uses this to refuse a profile that lies on its own axis: OCCT's
/// `BRepPrimAPI_MakeRevol` reports `IsDone() == true` with a **null** shape for
/// that input, which would fault downstream. The checked binding rejects the
/// null (ferrocad_occt_cxx 0.5), but the pre-check gives the user a domain
/// reason (`DegenerateProfile`) instead of a kernel exception. Vertices are
/// checked first, then each edge's curve is sampled, so an arc whose endpoints
/// happen to sit on the axis is not mistaken for a degenerate profile. `None`
/// when there is no vertex and no bounded edge to sample; the caller then leaves
/// the decision to OCCT.
fn profile_leaves_axis(
    backend: &dyn GeometryBackend,
    shape: &TopoDS_Shape,
    center: Vector3,
    axis: Vector3,
) -> Option<bool> {
    let length = axis.length();
    if length <= 0.0 || !length.is_finite() {
        return None;
    }
    let unit = axis.scale(1.0 / length);
    let tolerance = ferrocad_curves::TOLERANCE;

    let radial = |point: Vector3| {
        let offset = point.sub(&center);
        offset.sub(&unit.scale(offset.dot(&unit))).length()
    };

    let mut seen = false;
    let vertices = sub_shape_map(shape, TopAbs_ShapeEnum::TopAbs_VERTEX);
    for index in 1..=vertices.Extent() {
        let vertex =
            ffi::b_rep::BRep_Tool_Pnt(ffi::topo_ds::TopoDS::Vertex(vertices.FindKey(index)));
        seen = true;
        if radial(Vector3::new(vertex.X(), vertex.Y(), vertex.Z())) > tolerance {
            return Some(true);
        }
    }

    let edges = sub_shape_map(shape, TopAbs_ShapeEnum::TopAbs_EDGE);
    for index in 1..=edges.Extent() {
        let probe = erase(edges.FindKey(index));
        let Ok(curve) = backend.curve_of(&probe) else {
            continue;
        };
        let Some((first, last)) = curve.parameter_range() else {
            // An unbounded basis curve (a box edge reports a `Line`); the vertices
            // above already placed its endpoints.
            continue;
        };
        for step in 0..=8 {
            let parameter = first + (last - first) * (step as f64 / 8.0);
            if !parameter.is_finite() {
                continue;
            }
            seen = true;
            if radial(curve.point_at(parameter)) > tolerance {
                return Some(true);
            }
        }
    }

    seen.then_some(false)
}

fn is_shell(shape: &TopoDS_Shape) -> bool {
    !shape.IsNull() && shape.ShapeType() == TopAbs_ShapeEnum::TopAbs_SHELL
}

/// Whether an analytic face's offset collapses or self-intersects past its
/// centre of curvature.
///
/// `offset` is measured along the face normal (positive outside the solid);
/// `reversed` means the face normal is opposite the surface normal.
fn offset_passes_curvature(surface: &SurfaceData, offset: f64, reversed: bool) -> bool {
    let sign = if reversed { -1.0 } else { 1.0 };
    match surface {
        SurfaceData::Cylinder { radius, .. } | SurfaceData::Sphere { radius, .. } => {
            *radius + offset * sign <= 0.0
        }
        SurfaceData::Torus { minor_radius, .. } => {
            // Only a minor radius that reaches zero collapses the tube. A fillet
            // on a small cylinder routinely creates a spindle torus (minor larger
            // than major) — the cup/crown shapes — and offsetting it inward by
            // less than the tube radius is perfectly valid; the checked build below
            // is the backstop for the rest.
            *minor_radius + offset * sign <= 0.0
        }
        _ => false,
    }
}

/// Sample the trimmed face domain and refuse an offset that would be singular at
/// any sampled principal curvature.
///
/// This is the generic fallback for surfaces the analytic check does not cover
/// (B-splines, surfaces of revolution, ...). It is deliberately conservative:
/// undefined curvature samples are skipped, and a coarse grid can miss a narrow
/// spike, so `thick_solid`'s `IsNull()` guard remains the backstop.
fn sampled_offset_passes_curvature(
    backend: &dyn GeometryBackend,
    face: &Shape,
    offset: f64,
    reversed: bool,
) -> bool {
    let Ok((u0, u1, v0, v1)) = backend.face_parameter_range(face) else {
        return false;
    };
    if !(u0.is_finite() && u1.is_finite() && v0.is_finite() && v1.is_finite()) {
        return false;
    }
    let sign = if reversed { -1.0 } else { 1.0 };
    // Midpoints avoid the periodic seam and exact poles/apexes.
    const STEPS: usize = 5;
    for i in 0..STEPS {
        let u = u0 + (u1 - u0) * ((i as f64) + 0.5) / (STEPS as f64);
        for j in 0..STEPS {
            let v = v0 + (v1 - v0) * ((j as f64) + 0.5) / (STEPS as f64);
            let Ok((min, max)) = backend.face_curvature_at(face, u, v) else {
                continue;
            };
            if 1.0 + offset * sign * min <= 0.0 || 1.0 + offset * sign * max <= 0.0 {
                return true;
            }
        }
    }
    false
}

/// Whether `face` is one of the closing faces `make_thickness` removes.
fn is_closing_face(face: &TopoDS_Shape, closing: &TopTools_ListOfShape) -> bool {
    let mut iterator = ffi::top_tools::TopTools_ListIteratorOfListOfShape_new(closing);
    while iterator.More() {
        if iterator.Value().IsSame(face) {
            return true;
        }
        iterator.pin_mut().Next();
    }
    false
}

impl GeometryBackend for OcctBackend {
    fn make_box(&self, length: f64, width: f64, height: f64) -> Result<Shape, GeomError> {
        positive(length, "box length must be positive and finite")?;
        positive(width, "box width must be positive and finite")?;
        positive(height, "box height must be positive and finite")?;
        let origin = ffi::gp::new_point(0.0, 0.0, 0.0);
        let mut make = ffi::b_rep_prim_api::BRepPrimAPI_MakeBox_new(&origin, length, width, height)
            .map_err(|e| occt_exception("make_box", e))?;
        let shape = ffi::b_rep_prim_api::BRepPrimAPI_MakeBox_shape(make.pin_mut())
            .map_err(|e| occt_exception("make_box", e))?;
        Ok(erase(&shape))
    }

    fn make_cylinder(
        &self,
        radius: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, GeomError> {
        positive(radius, "cylinder radius must be positive and finite")?;
        positive(height, "cylinder height must be positive and finite")?;
        let axis = axis_from(base, direction)?;
        let mut make = ffi::b_rep_prim_api::BRepPrimAPI_MakeCylinder_new(&axis, radius, height)
            .map_err(|e| occt_exception("make_cylinder", e))?;
        let shape = ffi::b_rep_prim_api::BRepPrimAPI_MakeCylinder_shape(make.pin_mut())
            .map_err(|e| occt_exception("make_cylinder", e))?;
        Ok(erase(&shape))
    }

    fn make_sphere(&self, radius: f64, center: Vector3) -> Result<Shape, GeomError> {
        positive(radius, "sphere radius must be positive and finite")?;
        let origin = point(center);
        let direction = ffi::gp::gp_Dir_new(0.0, 0.0, 1.0);
        let axis = ffi::gp::gp_Ax2_new(&origin, &direction);
        let mut make =
            ffi::b_rep_prim_api::BRepPrimAPI_MakeSphere_new(&axis, radius, std::f64::consts::TAU)
                .map_err(|e| occt_exception("make_sphere", e))?;
        let shape = ffi::b_rep_prim_api::BRepPrimAPI_MakeSphere_shape(make.pin_mut())
            .map_err(|e| occt_exception("make_sphere", e))?;
        Ok(erase(&shape))
    }

    fn make_cone(
        &self,
        radius1: f64,
        radius2: f64,
        height: f64,
        base: Vector3,
        direction: Vector3,
    ) -> Result<Shape, GeomError> {
        positive(height, "cone height must be positive and finite")?;
        if !radius1.is_finite() || !radius2.is_finite() || radius1 < 0.0 || radius2 < 0.0 {
            return Err(OcctError::InvalidInput {
                what: "cone radii must be finite and not negative",
            }
            .into());
        }
        if radius1 == 0.0 && radius2 == 0.0 {
            return Err(OcctError::InvalidInput {
                what: "cone radii cannot both be zero",
            }
            .into());
        }
        let axis = axis_from(base, direction)?;
        let mut make = ffi::b_rep_prim_api::BRepPrimAPI_MakeCone_new(
            &axis,
            radius1,
            radius2,
            height,
            std::f64::consts::TAU,
        )
        .map_err(|e| occt_exception("make_cone", e))?;
        let shape = ffi::b_rep_prim_api::BRepPrimAPI_MakeCone_shape(make.pin_mut())
            .map_err(|e| occt_exception("make_cone", e))?;
        Ok(erase(&shape))
    }

    fn make_torus(
        &self,
        radius1: f64,
        radius2: f64,
        center: Vector3,
        direction: Vector3,
        angle1: f64,
        angle2: f64,
        angle: f64,
    ) -> Result<Shape, GeomError> {
        positive(radius1, "torus major radius must be positive and finite")?;
        positive(radius2, "torus minor radius must be positive and finite")?;
        if !(angle1.is_finite() && angle2.is_finite() && angle.is_finite()) {
            return Err(OcctError::InvalidInput {
                what: "torus angles must be finite",
            }
            .into());
        }
        let axis = axis_from(center, direction)?;
        let mut make = ffi::b_rep_prim_api::BRepPrimAPI_MakeTorus_new(
            &axis, radius1, radius2, angle1, angle2, angle,
        )
        .map_err(|e| occt_exception("make_torus", e))?;
        let shape = ffi::b_rep_prim_api::BRepPrimAPI_MakeTorus_shape(make.pin_mut())
            .map_err(|e| occt_exception("make_torus", e))?;
        Ok(erase(&shape))
    }

    fn make_edge(&self, curve: &EdgeCurve) -> Result<Shape, GeomError> {
        match curve {
            EdgeCurve::LineSegment(segment) => {
                let start = point(segment.start());
                let end = point(segment.end());
                let mut make =
                    ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_gp_Pnt_gp_Pnt(&start, &end);
                if !make.IsDone() {
                    return Err(OcctError::NotDone {
                        operation: "make_edge",
                    }
                    .into());
                }
                Ok(erase(ffi::topo_ds::cast_edge_to_shape(
                    make.pin_mut().Edge(),
                )))
            }
            EdgeCurve::Circle(circle) => edge_from_circle(circle),
            EdgeCurve::Arc(arc) => {
                if arc.is_closed() {
                    // A full turn is a circle; `GC_MakeArcOfCircle` needs three
                    // distinct points, and the mid point would coincide.
                    return edge_from_circle(&arc.circle());
                }
                let start = point(arc.start());
                let middle = point(arc.point_at(arc.first() + arc.sweep() / 2.0));
                let end = point(arc.end());
                let arc_maker =
                    ffi::gc::GC_MakeArcOfCircle_point_point_point(&start, &middle, &end);
                let trimmed = ffi::gc::GC_MakeArcOfCircle_Value(&*arc_maker);
                if trimmed.is_null() {
                    return Err(OcctError::NotDone {
                        operation: "make_edge (arc)",
                    }
                    .into());
                }
                let curve = ffi::geom::new_HandleGeomCurve_from_HandleGeom_TrimmedCurve(&*trimmed);
                let mut make =
                    ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_HandleGeomCurve(&*curve);
                if !make.IsDone() {
                    return Err(OcctError::NotDone {
                        operation: "make_edge (arc)",
                    }
                    .into());
                }
                Ok(erase(ffi::topo_ds::cast_edge_to_shape(
                    make.pin_mut().Edge(),
                )))
            }
            EdgeCurve::Line(_) => Err(unsupported("make_edge for an infinite line")),
            EdgeCurve::Ellipse(ellipse) => edge_from_ellipse(ellipse),
            EdgeCurve::EllipticalArc(arc) => {
                let ellipse = arc.ellipse();
                edge_from_conic(
                    3,
                    &ellipse,
                    arc.first(),
                    arc.last(),
                    "make_edge (elliptical arc)",
                )
            }
            EdgeCurve::Hyperbola(_) => Err(unsupported("make_edge for an unbounded hyperbola")),
            EdgeCurve::ArcOfHyperbola(arc) => {
                let hyperbola = arc.hyperbola();
                edge_from_conic(
                    4,
                    &hyperbola,
                    arc.first(),
                    arc.last(),
                    "make_edge (arc of hyperbola)",
                )
            }
            EdgeCurve::Parabola(_) => Err(unsupported("make_edge for an unbounded parabola")),
            EdgeCurve::ArcOfParabola(arc) => {
                let parabola = arc.parabola();
                edge_from_conic(
                    5,
                    &parabola,
                    arc.first(),
                    arc.last(),
                    "make_edge (arc of parabola)",
                )
            }
            EdgeCurve::BezierCurve(curve) => edge_from_bezier(curve),
            EdgeCurve::BSplineCurve(curve) => edge_from_nurbs(curve),
            EdgeCurve::OffsetCurve(curve) => {
                let basis = self.make_edge(curve.basis())?;
                let basis_occt = downcast(&basis)?;
                let basis_guard = basis_occt.borrow();
                let basis_inner = basis_guard
                    .as_ref()
                    .ok_or(OcctError::InvalidInput { what: "null basis edge" })?;
                let direction = curve.direction();
                let edge = (|| {
                    if !is_edge(basis_inner) {
                        return None;
                    }
                    let mut bf = 0.0;
                    let mut bl = 0.0;
                    let base = ffi::b_rep::BRep_Tool_Curve(
                        ffi::topo_ds::TopoDS::Edge(basis_inner),
                        &mut bf,
                        &mut bl,
                    );
                    if base.IsNull() {
                        return None;
                    }
                    let dir = ffi::gp::gp_Dir_new(direction.x, direction.y, direction.z);
                    let offset = ffi::geom::Geom_OffsetCurve_new(&base, curve.offset(), &dir).ok()?;
                    let offset = ffi::geom::new_HandleGeomCurve_from_HandleGeom_OffsetCurve(&offset);
                    let mut make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_CurveRange(
                        &offset,
                        curve.first(),
                        curve.last(),
                    )
                    .ok()?;
                    if !make.IsDone() {
                        return None;
                    }
                    Some(ffi::topo_ds::TopoDS_Shape_to_owned(
                        ffi::topo_ds::cast_edge_to_shape(make.pin_mut().Edge()),
                    ))
                })();
                let Some(edge) = edge else {
                    return Err(OcctError::NotDone {
                        operation: "make_edge (offset curve)",
                    }
                    .into());
                };
                Ok(erase(&edge))
            }
        }
    }

    fn make_wire(&self, edges: &[Shape]) -> Result<Shape, GeomError> {
        let mut make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeWire_new();
        for edge in edges {
            let occt = downcast(edge)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null edge" })?;
            if !is_edge(inner) {
                return Err(OcctError::InvalidInput {
                    what: "make_wire expects edges",
                }
                .into());
            }
            make.pin_mut().add_edge(ffi::topo_ds::TopoDS::Edge(inner));
        }
        if !make.IsDone() {
            return Err(OcctError::NotDone {
                operation: "make_wire",
            }
            .into());
        }
        Ok(erase(ffi::topo_ds::cast_wire_to_shape(
            make.pin_mut().Wire(),
        )))
    }

    fn make_vertex(&self, at: Vector3) -> Result<Shape, GeomError> {
        let pnt = point(at);
        let mut make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeVertex_gp_Pnt(&pnt);
        Ok(erase(ffi::topo_ds::cast_vertex_to_shape(
            make.pin_mut().Vertex(),
        )))
    }

    fn vertex_point(&self, shape: &Shape) -> Option<Vector3> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_vertex(inner) {
            return None;
        }
        let pnt = ffi::b_rep::BRep_Tool_Pnt(ffi::topo_ds::TopoDS::Vertex(inner));
        Some(Vector3::new(pnt.X(), pnt.Y(), pnt.Z()))
    }

    fn make_bspline_edge(&self, points: &[Vector3], periodic: bool) -> Result<Shape, GeomError> {
        if points.len() < 2 {
            return Err(OcctError::InvalidInput {
                what: "a B-spline needs at least two points",
            }
            .into());
        }
        let mut array = ffi::t_col_gp::TColgp_HArray1OfPnt_new(1, points.len() as i32);
        for (index, value) in points.iter().enumerate() {
            let value = point(*value);
            array.pin_mut().SetValue(index as i32 + 1, &value);
        }
        let array = ffi::t_col_gp::new_HandleTColgpHArray1OfPnt_from_TColgpHArray1OfPnt(array);
        let mut interpolate =
            ffi::geom_api::GeomAPI_Interpolate_new_checked(&array, periodic, 1e-7)
                .map_err(|e| occt_exception("make_bspline_edge", e))?;
        ffi::geom_api::GeomAPI_Interpolate_perform(interpolate.pin_mut())
            .map_err(|e| occt_exception("make_bspline_edge", e))?;
        let curve = ffi::geom_api::GeomAPI_Interpolate_Curve(&interpolate);
        let curve = ffi::geom::new_HandleGeomCurve_from_HandleGeom_BSplineCurve(&curve);
        let mut make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_HandleGeomCurve(&curve);
        let shape = erase(ffi::topo_ds::cast_edge_to_shape(make.pin_mut().Edge()));
        if !make.IsDone() {
            return Err(OcctError::NotDone {
                operation: "make_bspline_edge",
            }
            .into());
        }
        Ok(shape)
    }

    fn make_bspline_poles(
        &self,
        poles: &[Vector3],
        degree: i32,
        periodic: bool,
    ) -> Result<Shape, GeomError> {
        if poles.len() < 2 {
            return Err(OcctError::InvalidInput {
                what: "a B-spline needs at least two poles",
            }
            .into());
        }
        let mut coords = Vec::with_capacity(poles.len() * 3);
        for pole in poles {
            coords.extend_from_slice(&[pole.x, pole.y, pole.z]);
        }
        let curve = crate::curve::bspline_from_poles(&coords, degree, periodic);
        let Some(curve) = curve else {
            return Err(OcctError::NotDone {
                operation: "make_bspline_poles",
            }
            .into());
        };
        let curve = ffi::geom::new_HandleGeomCurve_from_HandleGeom_BSplineCurve(&curve);
        let mut make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_HandleGeomCurve(&curve);
        let shape = erase(ffi::topo_ds::cast_edge_to_shape(make.pin_mut().Edge()));
        if !make.IsDone() {
            return Err(OcctError::NotDone {
                operation: "make_bspline_poles",
            }
            .into());
        }
        Ok(shape)
    }

    fn add_wire_to_face(&self, face: &Shape, wire: &Shape) -> Result<Shape, GeomError> {
        let face_occt = downcast(face)?;
        let face_guard = face_occt.borrow();
        let face_inner = face_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null face",
        })?;
        let wire_occt = downcast(wire)?;
        let wire_guard = wire_occt.borrow();
        let wire_inner = wire_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null wire",
        })?;
        // Upstream's `BRep_Builder::Add(face, wire)`: no reversal, no containment
        // test. A caller that adds a hole reverses its wire itself.
        let added = crate::policy::face_add_wire(face_inner, wire_inner).map_err(GeomError::from)?;
        Ok(erase(&added))
    }

    fn make_face(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        let (first, rest) = wires.split_first().ok_or(OcctError::InvalidInput {
            what: "a face needs a wire",
        })?;
        let first_occt = downcast(first)?;
        let first_guard = first_occt.borrow();
        let first_inner = first_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null wire" })?;
        if !is_wire(first_inner) {
            return Err(OcctError::InvalidInput {
                what: "make_face expects wires",
            }
            .into());
        }
        // Upstream's `BRepBuilderAPI_MakeFace(wire)`: the surface is found from
        // the wire itself, so a wire that lies on a cylinder or a sphere still
        // bounds a face. See `fc_face_from_wire` for the tolerance retry.
        let outer = crate::policy::face_from_wire(first_inner).map_err(GeomError::from)?;
        if outer.is_null() {
            return Err(OcctError::NotDone {
                operation: "make_face",
            }
            .into());
        }
        let mut face = outer;
        for wire in rest {
            let occt = downcast(wire)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null wire" })?;
            if !is_wire(inner) {
                return Err(OcctError::InvalidInput {
                    what: "make_face expects wires",
                }
                .into());
            }
            // A hole must run opposite to the outer boundary; reverse it so the
            // boundary subtracts its area instead of adding another one.
            let reversed = ffi::topo_ds::Reversed(inner);
            let Some(reversed) = reversed.as_ref() else {
                return Err(OcctError::InvalidInput { what: "null wire" }.into());
            };
            let Some(source) = face.as_ref() else {
                return Err(OcctError::InvalidInput { what: "null face" }.into());
            };
            let next = crate::policy::face_add_wire(source, reversed).map_err(GeomError::from)?;
            if next.is_null() {
                return Err(OcctError::NotDone {
                    operation: "make_face",
                }
                .into());
            }
            face = next;
        }
        Ok(erase(&face))
    }

    fn make_faces(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        let mut faces = Vec::with_capacity(wires.len());
        let mut splitters = Vec::new();
        let mut all_planar = true;
        for wire in wires {
            let occt = downcast(wire)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null wire" })?;
            if !is_wire(inner) {
                return Err(OcctError::InvalidInput {
                    what: "make_faces expects wires",
                }
                .into());
            }

            // A self-intersecting boundary splits into several loops (one face
            // per loop); a simple boundary stays on the ordinary path below.
            let split = crate::shape_ops::split_wire_into_faces(inner);
            if let Some(split) = split.as_ref() {
                let map = sub_shape_map(split, TopAbs_ShapeEnum::TopAbs_FACE);
                if map.Extent() > 1 {
                    for index in 1..=map.Extent() {
                        faces.push(erase(map.FindKey(index)));
                    }
                    continue;
                }
            }

            let make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeFace_wire(
                ffi::topo_ds::TopoDS::Wire(inner),
                true,
            );
            if make.IsDone() {
                faces.push(erase(ffi::topo_ds::cast_face_to_shape(make.Face())));
                continue;
            }
            // A boundary lying on an existing surface (for example a cylinder's
            // lateral wire) can still build a face when the builder is allowed
            // to find that surface.
            let make_any = ffi::b_rep_builder_api::BRepBuilderAPI_MakeFace_wire(
                ffi::topo_ds::TopoDS::Wire(inner),
                false,
            );
            if make_any.IsDone() {
                faces.push(erase(ffi::topo_ds::cast_face_to_shape(make_any.Face())));
                continue;
            }

            let mut list = ffi::top_tools::new_list_of_shape();
            let _ = list.pin_mut().Append(inner);
            let filled = crate::shape_ops::fill_wires(&list);
            let Some(filled) = filled.as_ref() else {
                // An open boundary cannot bound a face; it still subdivides the
                // faces around it (dangling ends are pruned by the boolean).
                splitters.push(wire.clone());
                continue;
            };
            let filled = erase(filled);
            // `BRepFill_Filling` can also "succeed" on an open boundary, but only
            // with a degenerate face. Such a wire is a cutter, not a boundary.
            let filled_area = self
                .mass_properties(&filled)
                .map(|mass| mass.area)
                .unwrap_or(0.0);
            if filled_area <= 1e-9 {
                splitters.push(wire.clone());
                continue;
            }
            all_planar = false;
            faces.push(filled);
        }

        if !splitters.is_empty() {
            if faces.is_empty() {
                return Err(OcctError::InvalidInput {
                    what: "an open wire cannot form a face",
                }
                .into());
            }
            let mut list = ffi::top_tools::new_list_of_shape();
            for shape in faces.iter().chain(splitters.iter()) {
                let occt = downcast(shape)?;
                let guard = occt.borrow();
                if let Some(inner) = guard.as_ref() {
                    let _ = list.pin_mut().Append(inner);
                }
            }
            let fused = crate::shape_ops::general_fuse(&list, 0.0);
            if let Some(fused) = fused.as_ref() {
                let map = sub_shape_map(fused, TopAbs_ShapeEnum::TopAbs_FACE);
                let mut regions = Vec::with_capacity(map.Extent() as usize);
                for index in 1..=map.Extent() {
                    let region = erase(map.FindKey(index));
                    // General Fuse keeps the degenerate slivers and the dangling
                    // cutters as regions of their own; neither bounds an area.
                    let area = self
                        .mass_properties(&region)
                        .map(|mass| mass.area)
                        .unwrap_or(0.0);
                    if area <= 1e-9 {
                        continue;
                    }
                    regions.push(self.without_dangling_wires(&region));
                }
                if !regions.is_empty() {
                    return if regions.len() == 1 {
                        Ok(regions.remove(0))
                    } else {
                        self.make_compound(&regions)
                    };
                }
            }
            return Err(OcctError::NotDone {
                operation: "make_faces",
            }
            .into());
        }

        // Coplanar faces that overlap or cross must be split into their regions;
        // General Fuse returns all parts, unlike a boolean union. Nested boundaries
        // are different: upstream keeps them as one face with holes.
        if all_planar && faces.len() > 1 {
            let area = |shape: &Shape| {
                self.mass_properties(shape)
                    .map(|mass| mass.area)
                    .unwrap_or(0.0)
            };
            let contains = |outer: &Shape, inner: &Shape| {
                let inner_area = area(inner);
                if inner_area <= 0.0 {
                    return false;
                }
                match self.common(outer, inner, 0.0) {
                    Ok(result) => {
                        let overlap = area(&result.shape);
                        (overlap - inner_area).abs() <= 1e-6 * inner_area.max(1.0)
                    }
                    Err(_) => false,
                }
            };
            // Nesting follows the even-odd rule: the outermost boundary is a face,
            // its direct children are holes, their children are islands, and so on.
            let count = faces.len();
            let mut parent: Vec<Option<usize>> = vec![None; count];
            for inner in 0..count {
                for outer in 0..count {
                    if inner == outer || !contains(&faces[outer], &faces[inner]) {
                        continue;
                    }
                    let smaller = parent[inner]
                        .map(|current| area(&faces[outer]) < area(&faces[current]))
                        .unwrap_or(true);
                    if smaller {
                        parent[inner] = Some(outer);
                    }
                }
            }
            if parent.iter().any(Option::is_some) {
                let depth = |mut index: usize| {
                    let mut depth = 0;
                    while let Some(up) = parent[index] {
                        depth += 1;
                        index = up;
                        if depth > count {
                            break;
                        }
                    }
                    depth
                };
                let even: Vec<usize> = (0..count).filter(|index| depth(*index) % 2 == 0).collect();
                let odd: Vec<usize> = (0..count).filter(|index| depth(*index) % 2 == 1).collect();
                let intersection_area = |a: &Shape, b: &Shape| match self.common(a, b, 0.0) {
                    Ok(result) => area(&result.shape),
                    Err(_) => 0.0,
                };

                // Positive faces that partially overlap must be unioned first; the
                // hole regions are then removed from the split result.
                let mut partial_overlap = false;
                'pairs: for (position, &a) in even.iter().enumerate() {
                    for &b in &even[position + 1..] {
                        let overlap = intersection_area(&faces[a], &faces[b]);
                        let smaller = area(&faces[a]).min(area(&faces[b]));
                        if overlap > 1e-9 && smaller - overlap > 1e-9 {
                            partial_overlap = true;
                            break 'pairs;
                        }
                    }
                }
                if !odd.is_empty() && partial_overlap {
                    // Include the hole boundaries too: General Fuse must split on
                    // them so there is a region inside each hole to discard.
                    let mut list = ffi::top_tools::new_list_of_shape();
                    for face in &faces {
                        let occt = downcast(face)?;
                        let guard = occt.borrow();
                        if let Some(inner) = guard.as_ref() {
                            let _ = list.pin_mut().Append(inner);
                        }
                    }
                    let fused = crate::shape_ops::general_fuse(&list, 0.0);
                    if let Some(fused) = fused.as_ref() {
                        let map = sub_shape_map(fused, TopAbs_ShapeEnum::TopAbs_FACE);
                        let mut kept = Vec::new();
                        for index in 1..=map.Extent() {
                            let region = erase(map.FindKey(index));
                            let inside_hole =
                                odd.iter().any(|&hole| contains(&faces[hole], &region));
                            if !inside_hole {
                                kept.push(region);
                            }
                        }
                        if !kept.is_empty() {
                            return if kept.len() == 1 {
                                Ok(kept.remove(0))
                            } else {
                                self.make_compound(&kept)
                            };
                        }
                    }
                }

                let mut built = Vec::new();
                for node in 0..count {
                    if depth(node) % 2 != 0 {
                        continue;
                    }
                    let mut boundaries = vec![wires[node].clone()];
                    let mut holes: Vec<(f64, Shape)> = (0..count)
                        .filter(|&child| parent[child] == Some(node))
                        .map(|child| (area(&faces[child]), wires[child].clone()))
                        .collect();
                    holes
                        .sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                    boundaries.extend(holes.into_iter().map(|(_, wire)| wire));
                    if let Ok(face) = self.make_face(&boundaries) {
                        built.push(face);
                    }
                }
                if !built.is_empty() {
                    return if built.len() == 1 {
                        Ok(built.remove(0))
                    } else {
                        self.make_compound(&built)
                    };
                }
            }

            let mut list = ffi::top_tools::new_list_of_shape();
            for face in &faces {
                let occt = downcast(face)?;
                let guard = occt.borrow();
                if let Some(inner) = guard.as_ref() {
                    let _ = list.pin_mut().Append(inner);
                }
            }
            let fused = crate::shape_ops::general_fuse(&list, 0.0);
            if let Some(fused) = fused.as_ref() {
                let map = sub_shape_map(fused, TopAbs_ShapeEnum::TopAbs_FACE);
                let mut regions = Vec::with_capacity(map.Extent() as usize);
                for index in 1..=map.Extent() {
                    regions.push(erase(map.FindKey(index)));
                }
                if regions.len() > 1 {
                    return self.make_compound(&regions);
                }
            }
        }
        match faces.len() {
            0 => Err(OcctError::InvalidInput {
                what: "a face needs a wire",
            }
            .into()),
            1 => Ok(faces.remove(0)),
            _ => self.make_compound(&faces),
        }
    }

    fn make_face_on_surface(
        &self,
        surface: &SurfaceSpec,
        wires: &[Shape],
    ) -> Result<Shape, GeomError> {
        if wires.is_empty() {
            return Err(OcctError::InvalidInput {
                what: "a face needs a wire",
            }
            .into());
        }
        let mut list = ffi::top_tools::new_list_of_shape();
        for wire in wires {
            let occt = downcast(wire)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null wire" })?;
            if !is_wire(inner) {
                return Err(OcctError::InvalidInput {
                    what: "make_face_on_surface expects wires",
                }
                .into());
            }
            let _ = list.pin_mut().Append(inner);
        }
        let face = crate::policy::make_face_on_surface(surface, &list).map_err(GeomError::from)?;
        match face.as_ref() {
            Some(face) => Ok(erase(face)),
            None => Err(OcctError::NotDone {
                operation: "make_face_on_surface",
            }
            .into()),
        }
    }

    fn make_face_on_band(
        &self,
        surface: &SurfaceSpec,
        u1: f64,
        u2: f64,
        v1: f64,
        v2: f64,
    ) -> Result<Shape, GeomError> {
        let face = crate::policy::face_on_surface_band(surface, u1, u2, v1, v2)
            .map_err(GeomError::from)?;
        Ok(erase(&face))
    }

    fn surface_type(&self, shape: &Shape) -> Option<String> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        let surface = ffi::b_rep::BRep_Tool_Surface(ffi::topo_ds::TopoDS::Face(inner));
        let name = ffi::standard::type_name(ffi::geom::DynamicType(surface.as_ref()?));
        Some(
            match name.as_str() {
                "Geom_Plane" => "Part::GeomPlane",
                "Geom_CylindricalSurface" => "Part::GeomCylinder",
                "Geom_ConicalSurface" => "Part::GeomCone",
                "Geom_SphericalSurface" => "Part::GeomSphere",
                "Geom_ToroidalSurface" => "Part::GeomToroid",
                "Geom_BSplineSurface" => "Part::GeomBSplineSurface",
                _ => "Part::GeomSurface",
            }
            .to_string(),
        )
    }

    fn surface_data(&self, shape: &Shape) -> Option<SurfaceData> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        match crate::surface_frame::of(ffi::topo_ds::TopoDS::Face(inner)) {
            Some(frame) => Some(frame.into_surface_data()),
            None => self
                .surface_type(shape)
                .map(|type_id| SurfaceData::Other { type_id }),
        }
    }

    fn sew(&self, shape: &Shape, tolerance: f64) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let sewn = crate::part_ops::sew_shape(inner, tolerance).map_err(GeomError::from)?;
        match sewn.as_ref() {
            Some(sewn) => Ok(erase(sewn)),
            None => Err(OcctError::NotDone { operation: "sew" }.into()),
        }
    }

    fn connect_edges_to_wires(
        &self,
        shape: &Shape,
        shared: bool,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let wires = crate::policy::connect_edges_to_wires(inner, shared, tolerance)?;
        Ok(erase(&wires))
    }

    fn to_nurbs(&self, shape: &Shape) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let converted = crate::part_ops::to_nurbs(inner).map_err(GeomError::from)?;
        match converted.as_ref() {
            Some(converted) => Ok(erase(converted)),
            None => Err(OcctError::NotDone {
                operation: "to_nurbs",
            }
            .into()),
        }
    }

    fn sub_shapes_of_type(&self, shape: &Shape, kind: &str) -> Vec<Shape> {
        let Ok(occt) = downcast(shape) else {
            return Vec::new();
        };
        let guard = occt.borrow();
        let Some(inner) = guard.as_ref() else {
            return Vec::new();
        };
        let shape_type = match kind {
            "Compound" => TopAbs_ShapeEnum::TopAbs_COMPOUND,
            "CompSolid" => TopAbs_ShapeEnum::TopAbs_COMPSOLID,
            _ => return Vec::new(),
        };
        let Some(compound) = crate::part_ops::shape_sub_shapes_of_type(inner, shape_type)
            .as_ref()
            .map(erase)
        else {
            return Vec::new();
        };
        // `fc_shape_sub_shapes_of_type` wraps the map in a compound so it can
        // cross the bridge; its direct children are the sub-shapes themselves.
        let compound_occt = match downcast(&compound) {
            Ok(occt) => occt,
            Err(_) => return Vec::new(),
        };
        let compound_guard = compound_occt.borrow();
        let Some(compound_inner) = compound_guard.as_ref() else {
            return Vec::new();
        };
        history::children(compound_inner)
            .iter()
            .filter_map(|child| child.as_ref().map(erase))
            .collect()
    }

    fn child_shapes_of_type(
        &self,
        shape: &Shape,
        kind: &str,
        avoid: Option<&str>,
    ) -> Result<Vec<Shape>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        if inner.IsNull() {
            return Ok(Vec::new());
        }
        let shape_type = count_kind(kind).ok_or(OcctError::InvalidInput {
            what: "shape type",
        })?;
        let map = crate::shape::sub_shape_map(inner, shape_type);
        let Some(avoid) = avoid.filter(|name| !name.is_empty()) else {
            return Ok((1..=map.Extent())
                .map(|index| erase(map.FindKey(index)))
                .collect());
        };
        let avoid_type = count_kind(avoid).ok_or(OcctError::InvalidInput {
            what: "avoid type",
        })?;
        // A map from each `kind` sub-shape to the `avoid` ancestors above it;
        // one with a non-empty list is filtered out (upstream's `findAncestor`).
        let mut ancestors = ffi::top_tools::new_indexed_data_map_of_shape_list_of_shape();
        ffi::top_exp::TopExp::MapShapesAndAncestors(
            inner,
            shape_type,
            avoid_type,
            ancestors.pin_mut(),
        );
        Ok((1..=map.Extent())
            .filter(|index| {
                let key = ancestors.FindIndex(map.FindKey(*index));
                key == 0 || ancestors.FindFromIndex(key).Extent() == 0
            })
            .map(|index| erase(map.FindKey(index)))
            .collect())
    }

    fn null_shape(&self) -> Option<Shape> {
        // No binding constructs a null `TopoDS_Shape` directly; a
        // default-constructed sub-shape is null, and upcasting it is the same value.
        let face = ffi::topo_ds::TopoDS_Face_new();
        let shape = ffi::topo_ds::cast_face_to_shape(face.as_ref()?);
        Some(erase(shape))
    }

    fn children(&self, shape: &Shape) -> Vec<Shape> {
        let Ok(occt) = downcast(shape) else {
            return Vec::new();
        };
        let guard = occt.borrow();
        let Some(inner) = guard.as_ref() else {
            return Vec::new();
        };
        history::children(inner)
            .iter()
            .filter_map(|child| child.as_ref().map(erase))
            .collect()
    }

    fn outer_wire(&self, shape: &Shape) -> Option<Shape> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        if !is_face(inner) {
            return None;
        }
        let wire = ffi::b_rep_tools::outer_wire(ffi::topo_ds::TopoDS::Face(inner));
        Some(erase(ffi::topo_ds::cast_wire_to_shape(wire.as_ref()?)))
    }

    fn curve_of(&self, shape: &Shape) -> Result<EdgeCurve, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        crate::curve::edge_curve(inner)
    }

    fn fuse(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        boolean(a, b, CutOperation::Fuse, tolerance)
    }

    fn cut(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        boolean(a, b, CutOperation::Cut, tolerance)
    }

    fn fillet(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, GeomError> {
        topology::fillet(shape, edges, radius)
    }

    fn fillet_variable(
        &self,
        shape: &Shape,
        edges: &[Shape],
        start_radii: &[f64],
        end_radii: &[f64],
    ) -> Result<Shape, GeomError> {
        crate::surface_ops::fillet_variable(shape, edges, start_radii, end_radii)
    }

    fn make_helix(
        &self,
        pitch: f64,
        height: f64,
        radius: f64,
        angle: f64,
        left: bool,
    ) -> Result<Shape, GeomError> {
        crate::surface_ops::make_helix_edge(pitch, height, radius, angle, left)
    }

    fn make_thread(
        &self,
        pitch: f64,
        depth: f64,
        height: f64,
        radius: f64,
    ) -> Result<Shape, GeomError> {
        crate::surface_ops::make_thread(pitch, depth, height, radius)
    }

    /// `BRepTools_ReShape` with one member removed, applied to the whole shape.
    fn remove_shape(&self, shape: &Shape, sub: &Shape) -> Result<Shape, GeomError> {
        let shape_occt = downcast(shape)?;
        let shape_guard = shape_occt.borrow();
        let shape_inner = shape_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null shape",
        })?;
        let sub_occt = downcast(sub)?;
        let sub_guard = sub_occt.borrow();
        let sub_inner = sub_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null sub-shape",
        })?;
        let mut reshape = ffi::b_rep_tools::BRepTools_ReShape_new();
        reshape.pin_mut().Remove(sub_inner);
        let result = ffi::b_rep_tools::BRepTools_ReShape_Apply(
            reshape.pin_mut(),
            shape_inner,
            TopAbs_ShapeEnum::TopAbs_SHAPE,
        );
        Ok(erase(&result))
    }

    /// `BRepTools_ReShape` with one sub-shape replaced, applied to the whole shape.
    fn replace_shape(&self, shape: &Shape, from: &Shape, to: &Shape) -> Result<Shape, GeomError> {
        let shape_occt = downcast(shape)?;
        let shape_guard = shape_occt.borrow();
        let shape_inner = shape_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null shape",
        })?;
        let from_occt = downcast(from)?;
        let from_guard = from_occt.borrow();
        let from_inner = from_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null sub-shape",
        })?;
        let to_occt = downcast(to)?;
        let to_guard = to_occt.borrow();
        let to_inner = to_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null replacement",
        })?;
        let mut reshape = ffi::b_rep_tools::BRepTools_ReShape_new();
        reshape.pin_mut().Replace(from_inner, to_inner);
        let result = ffi::b_rep_tools::BRepTools_ReShape_Apply(
            reshape.pin_mut(),
            shape_inner,
            TopAbs_ShapeEnum::TopAbs_SHAPE,
        );
        Ok(erase(&result))
    }

    fn common(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        boolean(a, b, CutOperation::Common, tolerance)
    }

    fn make_compound(&self, shapes: &[Shape]) -> Result<Shape, GeomError> {
        if shapes.is_empty() {
            return Err(OcctError::InvalidInput {
                what: "a compound needs at least one shape",
            }
            .into());
        }
        let mut compound = ffi::topo_ds::TopoDS_Compound_new();
        let builder = ffi::b_rep::BRep_Builder_new();
        let builder = ffi::b_rep::BRep_Builder_upcast_to_topods_builder(&builder);
        builder.MakeCompound(compound.pin_mut());

        // `TopoDS_Builder::Add(S, C)` takes the container first and the child
        // second; the cxx binding keeps that order (`shape` is the compound).
        let mut compound = ffi::topo_ds::TopoDS_Compound_as_shape(compound);
        for shape in shapes {
            let occt = downcast(shape)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null shape" })?;
            builder.Add(compound.pin_mut(), inner);
        }
        Ok(erase(&compound))
    }

    fn make_comp_solid(&self, solids: &[Shape]) -> Result<Shape, GeomError> {
        if solids.is_empty() {
            return Err(OcctError::InvalidInput {
                what: "a comp-solid needs at least one solid",
            }
            .into());
        }
        let mut list = ffi::top_tools::new_list_of_shape();
        for solid in solids {
            let occt = downcast(solid)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null solid" })?;
            let _ = list.pin_mut().Append(inner);
        }
        let composed = crate::shape_ops::comp_solid(&list);
        let Some(composed) = composed.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "make_comp_solid",
            }
            .into());
        };
        Ok(erase(composed))
    }

    fn make_solid(&self, shell: &Shape) -> Result<Shape, GeomError> {
        let occt = downcast(shell)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shell" })?;
        if !is_shell(inner) {
            return Err(OcctError::InvalidInput {
                what: "make_solid expects a shell",
            }
            .into());
        }
        let mut make =
            ffi::b_rep_builder_api::BRepBuilderAPI_MakeSolid_new(ffi::topo_ds::TopoDS::Shell(inner));
        if !make.IsDone() {
            return Err(OcctError::NotDone {
                operation: "make_solid",
            }
            .into());
        }
        // Upstream's `makeElementSolid` orients the solid after adding its shells.
        let mut solid = ffi::topo_ds::TopoDS_Solid_to_owned(make.pin_mut().Solid());
        ffi::b_rep_lib::BRepLib::OrientClosedSolid(solid.pin_mut());
        Ok(erase(ffi::topo_ds::cast_solid_to_shape(&solid)))
    }

    fn make_shell(&self, faces: &[Shape]) -> Result<Shape, GeomError> {
        let shell = self.assemble_shell(faces)?;
        // Upstream's `makeElementBoolean(OpCodes::Shell)` re-sews the assembly
        // when the naive `BRep_Builder` shell is not a valid shell. Independently
        // built faces (a mesh's triangles, a set of planar regions) only share
        // geometry, not topology, so without this they never form a closed
        // shell.
        if self.is_valid(&shell) {
            return Ok(shell);
        }
        let occt = downcast(&shell)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shell" })?;
        match crate::part_ops::sew_shell(inner).ok().as_ref() {
            Some(sewn) => Ok(erase(sewn)),
            None => Ok(shell),
        }
    }

    fn make_shell_from_wires(&self, wires: &[Shape]) -> Result<Shape, GeomError> {
        if wires.is_empty() {
            return Err(OcctError::InvalidInput {
                what: "a shell needs at least one wire",
            }
            .into());
        }
        let mut faces = Vec::with_capacity(wires.len());
        for wire in wires {
            // Each wire bounds one planar face; upstream's wires are the
            // boundaries of a box's faces.
            faces.push(self.make_face(std::slice::from_ref(wire))?);
        }
        // No sewing here: this entry point assembles the faces it just made, and
        // upstream's `makeElementShellFromWires` does not run the shell sewing
        // `Part.makeShell` falls back to.
        self.assemble_shell(&faces)
    }

    fn make_loft(&self, wires: &[Shape], solid: bool) -> Result<Shape, GeomError> {
        if wires.len() < 2 {
            return Err(OcctError::InvalidInput {
                what: "a loft needs at least two sections",
            }
            .into());
        }
        let mut make = ffi::b_rep_offset_api::BRepOffsetAPI_ThruSections_new(solid);
        for wire in wires {
            let occt = downcast(wire)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null wire" })?;
            // Upstream's `makeLoft` also takes an edge (wrapped into a wire) and a
            // vertex, which is how a loft ends in an apex.
            match inner.ShapeType() {
                TopAbs_ShapeEnum::TopAbs_VERTEX => {
                    make.pin_mut().AddVertex(ffi::topo_ds::TopoDS::Vertex(inner))
                }
                TopAbs_ShapeEnum::TopAbs_EDGE => {
                    let mut profile_wire = ffi::b_rep_builder_api::BRepBuilderAPI_MakeWire_new();
                    profile_wire
                        .pin_mut()
                        .add_edge(ffi::topo_ds::TopoDS::Edge(inner));
                    if !profile_wire.IsDone() {
                        return Err(OcctError::NotDone {
                            operation: "make_loft",
                        }
                        .into());
                    }
                    make.pin_mut().AddWire(profile_wire.pin_mut().Wire());
                }
                TopAbs_ShapeEnum::TopAbs_WIRE => {
                    make.pin_mut().AddWire(ffi::topo_ds::TopoDS::Wire(inner));
                }
                _ => {
                    return Err(OcctError::InvalidInput {
                        what: "make_loft expects wires, edges or vertices",
                    }
                    .into());
                }
            }
        }
        // Upstream keeps the wires in the order given rather than letting OCCT
        // reorder them to match a common origin.
        make.pin_mut().CheckCompatibility(false);
        let progress = ffi::message::Message_ProgressRange_new();
        let shape =
            ffi::b_rep_offset_api::BRepOffsetAPI_ThruSections_build_shape(make.pin_mut(), &progress)
                .map_err(|e| occt_exception("make_loft", e))?;
        Ok(erase_checked(&shape)?)
    }

    fn make_ruled_surface(&self, first: &Shape, second: &Shape) -> Result<Shape, GeomError> {
        let first_occt = downcast(first)?;
        let second_occt = downcast(second)?;
        let first_guard = first_occt.borrow();
        let second_guard = second_occt.borrow();
        let a = first_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        let b = second_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        let face = crate::shape_ops::ruled_surface(a, b);
        let Some(face) = face.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "make_ruled_surface",
            }
            .into());
        };
        Ok(erase(face))
    }

    fn make_pipe(
        &self,
        spine: &Shape,
        profile: &Shape,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        let spine_occt = downcast(spine)?;
        let spine_guard = spine_occt.borrow();
        let spine_inner = spine_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null spine" })?;
        let profile_occt = downcast(profile)?;
        let profile_guard = profile_occt.borrow();
        let profile_inner = profile_guard.as_ref().ok_or(OcctError::InvalidInput {
            what: "null profile",
        })?;
        let piped = crate::shape_ops::pipe(spine_inner, profile_inner, tolerance);
        let Some(piped) = piped.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "make_pipe",
            }
            .into());
        };
        Ok(erase_checked(piped)?)
    }

    fn intrinsic_lineage(&self, shape: &Shape) -> Result<Lineage, GeomError> {
        // A container that holds a body keeps the map `intrinsic_history` already
        // describes; a shell, solid, loft or filled face names every result
        // element, which is the map the factory attaches upstream. Callers decide
        // where the count is known to match.
        let history = self
            .intrinsic_history(shape)
            .unwrap_or_else(|| self.name_every_element(shape));
        Ok(Lineage::from_history(&history, MapVersion::default()))
    }

    fn make_filled_face(&self, edges: &[Shape]) -> Result<Shape, GeomError> {
        let wire = self.make_wire(edges)?;
        let mut list = ffi::top_tools::new_list_of_shape();
        {
            let occt = downcast(&wire)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null wire" })?;
            list.pin_mut().Append(inner);
        }
        let face = crate::shape_ops::fill_wires(&list);
        let Some(face) = face.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "make_filled_face",
            }
            .into());
        };
        Ok(erase(face))
    }

    fn extrude(&self, shape: &Shape, vector: Vector3) -> Result<Shape, GeomError> {
        if vector.length() <= 0.0 || !vector.length().is_finite() {
            return Err(OcctError::InvalidInput {
                what: "extrusion needs a non-zero vector",
            }
            .into());
        }
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let direction = ffi::gp::new_vec(vector.x, vector.y, vector.z);
        let mut make =
            ffi::b_rep_prim_api::BRepPrimAPI_MakePrism_new(inner, &direction, true, true)
                .map_err(|e| occt_exception("extrude", e))?;
        let shape = ffi::b_rep_prim_api::BRepPrimAPI_MakePrism_shape(make.pin_mut())
            .map_err(|e| occt_exception("extrude", e))?;
        Ok(erase(&shape))
    }

    fn make_shape_from_mesh(
        &self,
        points: &[Vector3],
        facets: &[[usize; 3]],
        tolerance: f64,
        sew: bool,
    ) -> Result<Shape, GeomError> {
        // Upstream's `setFaces`: one triangular face per facet, degenerate facets
        // and out-of-range indices skipped. It does not share vertices/edges; the
        // optional sewing pass merges the coincident boundaries afterwards.
        const APPROXIMATION: f64 = 1e-6;
        let point = |index: usize| points.get(index).map(|p| ffi::gp::new_point(p.x, p.y, p.z));
        let mut compound = ffi::topo_ds::TopoDS_Compound_new();
        let builder = ffi::b_rep::BRep_Builder_new();
        let topology = ffi::b_rep::BRep_Builder_upcast_to_topods_builder(&builder);
        topology.MakeCompound(compound.pin_mut());
        let mut compound = ffi::topo_ds::TopoDS_Compound_as_shape(compound);
        let mut faces = 0usize;
        for facet in facets {
            let [a, b, c] = *facet;
            let (Some(p1), Some(p2), Some(p3)) = (point(a), point(b), point(c)) else {
                continue;
            };
            if p1.Distance(&p2) <= APPROXIMATION
                || p2.Distance(&p3) <= APPROXIMATION
                || p3.Distance(&p1) <= APPROXIMATION
            {
                continue;
            }
            let mut e1 = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_gp_Pnt_gp_Pnt(&p1, &p2);
            let mut e2 = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_gp_Pnt_gp_Pnt(&p2, &p3);
            let mut e3 = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_gp_Pnt_gp_Pnt(&p3, &p1);
            if !e1.IsDone() || !e2.IsDone() || !e3.IsDone() {
                continue;
            }
            let mut wire = ffi::b_rep_builder_api::BRepBuilderAPI_MakeWire_edge_edge_edge(
                e1.pin_mut().Edge(),
                e2.pin_mut().Edge(),
                e3.pin_mut().Edge(),
            );
            if !wire.IsDone() {
                continue;
            }
            let face =
                ffi::b_rep_builder_api::BRepBuilderAPI_MakeFace_wire(wire.pin_mut().Wire(), false);
            if !face.IsDone() {
                continue;
            }
            topology.Add(
                compound.pin_mut(),
                ffi::topo_ds::cast_face_to_shape(face.Face()),
            );
            faces += 1;
        }
        if faces == 0 {
            return Err(OcctError::NotDone {
                operation: "make_shape_from_mesh",
            }
            .into());
        }
        if !sew {
            return Ok(erase(&compound));
        }
        let tolerance = if tolerance > 0.0 { tolerance } else { 1e-6 };
        let sewn = crate::part_ops::sew_shape(&compound, tolerance).map_err(GeomError::from)?;
        Ok(erase(&sewn))
    }

    fn line_direction(&self, edge: &Shape) -> Option<Vector3> {
        surface_ops::edge_line_direction(edge).ok()
    }

    fn planar_normal(&self, shape: &Shape) -> Option<Vector3> {
        surface_ops::shape_plane_normal(shape).ok()
    }

    fn revolve(
        &self,
        shape: &Shape,
        center: Vector3,
        axis: Vector3,
        angle: f64,
    ) -> Result<Shape, GeomError> {
        if axis.length() <= 0.0 || !axis.length().is_finite() {
            return Err(OcctError::InvalidInput {
                what: "revolving needs a non-zero axis",
            }
            .into());
        }
        if !angle.is_finite() {
            return Err(OcctError::InvalidInput {
                what: "revolving needs a finite angle",
            }
            .into());
        }
        if angle == 0.0 {
            return Err(OcctError::InvalidInput {
                what: "revolving needs a non-zero angle",
            }
            .into());
        }
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        // `BRepPrimAPI_MakeRevol` reports a done build with a null shape when the
        // profile has no extent around the axis; refuse it here so the user gets a
        // domain reason instead of a kernel exception.
        if profile_leaves_axis(self, inner, center, axis) == Some(false) {
            return Err(OcctError::InvalidInput {
                what: "revolving a profile that lies on its axis",
            }
            .into());
        }
        let origin = point(center);
        let direction = ffi::gp::gp_Dir_new(axis.x, axis.y, axis.z);
        let axis = ffi::gp::gp_Ax1_new(&origin, &direction);
        let mut make = ffi::b_rep_prim_api::BRepPrimAPI_MakeRevol_new(inner, &axis, angle, true)
            .map_err(|e| occt_exception("revolve", e))?;
        let shape = ffi::b_rep_prim_api::BRepPrimAPI_MakeRevol_shape(make.pin_mut())
            .map_err(|e| occt_exception("revolve", e))?;
        Ok(erase(&shape))
    }

    fn bounds(&self, shape: &Shape) -> Option<(Vector3, Vector3)> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        let mut bnd = ffi::bnd::Bnd_Box_new();
        ffi::b_rep_bnd_lib::BRepBndLib::Add(inner, bnd.pin_mut(), false);
        if bnd.IsVoid() {
            return None;
        }
        // Drop the protective gap so the box is the tight one upstream reports.
        bnd.pin_mut().SetGap(0.0);
        let (mut xmin, mut ymin, mut zmin) = (0.0, 0.0, 0.0);
        let (mut xmax, mut ymax, mut zmax) = (0.0, 0.0, 0.0);
        bnd.Get(
            &mut xmin, &mut ymin, &mut zmin, &mut xmax, &mut ymax, &mut zmax,
        );
        Some((
            Vector3::new(xmin, ymin, zmin),
            Vector3::new(xmax, ymax, zmax),
        ))
    }

    fn is_infinite(&self, shape: &Shape) -> bool {
        let Some((min, max)) = self.bounds(shape) else {
            return false;
        };
        let infinite = |low: f64, high: f64| ffi::precision::Precision::IsInfinite(high - low);
        infinite(min.x, max.x) || infinite(min.y, max.y) || infinite(min.z, max.z)
    }

    fn mass_properties(&self, shape: &Shape) -> Option<MassProperties> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        // Gauss-Kronrod with span splitting is accurate on both swept B-splines
        // and spindle-torus offsets, where the adaptive `Eps` call can be
        // percent-level or 2e-5 wrong. It can also refine for minutes on a
        // *rotated* trimmed surface (a half-torus after an ordinary `move`),
        // while adaptive is fast there. Gate on the shape's own placement: a
        // `move` leaves a non-identity location, so moved bodies use adaptive,
        // and every body still in its construction frame uses GK. The test sees
        // the *original* shape — `localize` adds a translation location, which GK
        // tolerates.
        // GK is safe in the construction frame and under a pure translation
        // (which `localize` removes); a *rotation* location is what makes a
        // trimmed torus refine for minutes. A rotated body that still needs a
        // non-adaptive integrator uses the fixed order, which is accurate for the
        // spindle-torus shells that take this path.
        let gk_safe = inner.Location().IsIdentity()
            || crate::shape_ops::location_is_translation(inner.Location());
        let needs_gk = needs_gauss_kronrod(inner);
        // A rotation on the shape is what makes Gauss-Kronrod refine for minutes on
        // a trimmed torus, so a rotated body used to fall back to the fixed order.
        // That order is only about 1e-7 accurate on a rational B-spline, which is
        // not enough for a sphere scaled along one axis (its volume is pi/600 and
        // the fixed rule reads 2.3e-6 low). Take the location off instead: the
        // geometry stays where it was built, which is the frame Gauss-Kronrod is
        // fast in, and the centre is put back afterwards. When the location is not
        // a rigid motion the fixed order is the only option.
        let (stripped, frame) = if needs_gk && !gk_safe {
            strip_location(inner)
        } else {
            (None, None)
        };
        let gauss_kronrod = needs_gk && (gk_safe || frame.is_some());
        let fixed_order = needs_gk && !gauss_kronrod;
        // Integrate in a frame centred on the body. Mass properties of a shape far
        // from the origin are ill-conditioned in world coordinates: the Gauss-Kronrod
        // volume on a 0.3 mm half-torus moved to x = 100000 took 100 s, and the fixed
        // order loses digits there. Volume, area and the inertia about the centre are
        // translation invariant, so the local result is exact and only the centre
        // moves back with `offset`.
        let (local, offset) = localize(stripped.as_deref().unwrap_or(inner));
        let inner = local.as_ref()?;

        let mut linear = ffi::g_prop::GProps_new();
        ffi::b_rep_g_prop::BRepGProp::LinearProperties(inner, linear.pin_mut(), false, false);
        let length = linear.Mass();

        let mut surface = ffi::g_prop::GProps_new();
        ffi::b_rep_g_prop::BRepGProp::SurfacePropertiesEps(
            inner,
            surface.pin_mut(),
            crate::shape_ops::PROPERTY_EPS,
            false,
        );
        let area = surface.Mass();

        let mut volume = ffi::g_prop::GProps_new();
        if gauss_kronrod {
            // Only the volume is wanted, so the centre and inertia flags stay off
            // (asking for them is much slower).
            ffi::b_rep_g_prop::BRepGProp::VolumePropertiesGKProps(
                inner,
                volume.pin_mut(),
                crate::shape_ops::PROPERTY_GK_EPS,
                false,
                true,
                false,
                false,
                false,
            );
        } else if fixed_order {
            ffi::b_rep_g_prop::BRepGProp::VolumeProperties(
                inner,
                volume.pin_mut(),
                false,
                false,
                false,
            );
        } else {
            ffi::b_rep_g_prop::BRepGProp::VolumePropertiesEps(
                inner,
                volume.pin_mut(),
                crate::shape_ops::PROPERTY_EPS,
                false,
                false,
            );
        }
        // The GK refinement does not compute a centre unless asked (and asking is
        // slow), so take it from the adaptive call, which the `CenterOfMass` API
        // uses as well.
        let mut centroid = ffi::g_prop::GProps_new();
        ffi::b_rep_g_prop::BRepGProp::VolumePropertiesEps(
            inner,
            centroid.pin_mut(),
            crate::shape_ops::PROPERTY_EPS,
            false,
            false,
        );
        let centre = ffi::g_prop::GProp_GProps_CentreOfMass(&centroid);
        Some(MassProperties {
            length,
            area,
            volume: volume.Mass(),
            center_of_mass: {
                let local = Vector3::new(
                    centre.X() + offset.x,
                    centre.Y() + offset.y,
                    centre.Z() + offset.z,
                );
                match &frame {
                    Some(frame) => apply_frame(frame, local),
                    None => local,
                }
            },
        })
    }

    fn center_of_mass(&self, shape: &Shape) -> Option<Vector3> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        // Upstream's `getShapeProperties` rule: the property regime follows what
        // the shape contains, so a compound of faces measures its surface instead
        // of a zero-mass volume (whose centre is the origin).
        crate::shape_ops::center_of_mass(inner)
    }

    fn is_valid(&self, shape: &Shape) -> bool {
        let Ok(occt) = downcast(shape) else {
            return false;
        };
        let guard = occt.borrow();
        match guard.as_ref() {
            Some(inner) => crate::shape_ops::is_valid(inner),
            None => false,
        }
    }

    fn inertia_matrix(&self, shape: &Shape) -> Option<Matrix4> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        let values = crate::shape_ops::inertia_matrix(inner)?;
        let mut matrix = Matrix4::identity();
        for row in 0..3 {
            for column in 0..3 {
                matrix.m[row * 4 + column] = values[row * 3 + column];
            }
        }
        Some(matrix)
    }

    fn principal_properties(&self, shape: &Shape) -> Option<PrincipalProperties> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        let values = crate::shape_ops::principal_properties(inner)?;
        Some(PrincipalProperties {
            symmetry_axis: values.symmetry_axis,
            symmetry_point: values.symmetry_point,
            moments: (values.moments[0], values.moments[1], values.moments[2]),
            axes: (values.axes[0], values.axes[1], values.axes[2]),
            radius_of_gyration: (
                values.radius_of_gyration[0],
                values.radius_of_gyration[1],
                values.radius_of_gyration[2],
            ),
        })
    }

    fn clean(&self, shape: &Shape) -> Option<Shape> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        let mut op = ffi::shape_upgrade::UnifySameDomain_new(inner, true, true, false);
        op.pin_mut().build();
        Some(erase(op.shape()))
    }

    fn refine(&self, shape: &Shape) -> Option<OpResult> {
        let cleaned = self.clean(shape)?;
        let before = downcast(shape).ok()?.borrow();
        let after = downcast(&cleaned).ok()?.borrow();
        let history = refine_history(before.as_ref()?, after.as_ref()?);
        Some(OpResult::new(cleaned, history))
    }

    fn shape_type(&self, shape: &Shape) -> Option<&'static str> {
        crate::part_ops::shape_kind(shape)
    }

    fn project(&self, shape: &Shape, tools: &[Shape]) -> Result<Shape, GeomError> {
        // Upstream's `Shape.project` is a *normal* projection
        // (`BRepAlgo_NormalProjection`), not a parallel one: it lays each tool on
        // the target along the target's own normals, which is what wrapping a
        // sketch onto a curved face needs.
        if tools.is_empty() {
            return Err(OcctError::InvalidInput {
                what: "project needs at least one tool shape",
            }
            .into());
        }
        let target = downcast(shape)?;
        let guard = target.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut list = ffi::top_tools::new_list_of_shape();
        for tool in tools {
            let occt = downcast(tool)?;
            let tool_guard = occt.borrow();
            let piece = tool_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null shape" })?;
            list.pin_mut().Append(piece);
        }
        let projected = crate::part_ops::project_normal(inner, &list).map_err(GeomError::from)?;
        match projected.as_ref() {
            Some(projected) => Ok(erase(projected)),
            None => Err(OcctError::NotDone {
                operation: "project",
            }
            .into()),
        }
    }

    fn project_shape(
        &self,
        target: &Shape,
        tool: &Shape,
        direction: Vector3,
        parallel: bool,
    ) -> Result<Shape, GeomError> {
        crate::part_ops::project(tool, target, direction, parallel)
    }

    fn defeature(&self, shape: &Shape, faces: &[Shape]) -> Result<Shape, GeomError> {
        crate::part_ops::defeature(shape, faces)
    }

    fn make_offset(&self, shape: &Shape, distance: f64, join: i32) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let offset = crate::shape_ops::offset(inner, distance, join);
        let Some(offset) = offset.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "make_offset",
            }
            .into());
        };
        Ok(erase_checked(offset)?)
    }

    fn offset_2d(
        &self,
        shape: &Shape,
        offset: f64,
        join: i32,
        fill: bool,
        open_result: bool,
        intersection: bool,
    ) -> Result<Shape, GeomError> {
        crate::part_ops::offset_2d(shape, offset, join, fill, open_result, intersection)
    }

    fn make_thickness(
        &self,
        shape: &Shape,
        closing_faces: &[Shape],
        thickness: f64,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        if !thickness.is_finite() || thickness == 0.0 {
            return Err(OcctError::InvalidInput {
                what: "make_thickness needs a non-zero thickness",
            }
            .into());
        }
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut list = ffi::top_tools::new_list_of_shape();
        for face in closing_faces {
            let face_occt = downcast(face)?;
            let face_guard = face_occt.borrow();
            let face_inner = face_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null face" })?;
            let _ = list.pin_mut().Append(face_inner);
        }
        // Refuse an analytic offset that passes the centre of curvature before
        // OCCT silently returns a null shape (S-01: R=5 fillet, -8 thickness).
        // General surfaces still rely on the `IsNull()` guard below.
        let mut explorer = ffi::top_exp::TopExp_Explorer_new(inner, TopAbs_ShapeEnum::TopAbs_FACE);
        while explorer.More() {
            let face = explorer.Current();
            if !is_closing_face(face, list.as_ref().expect("the closing list")) {
                let face_shape = erase(face);
                let reversed = matches!(
                    face.Orientation(),
                    ffi::top_abs::TopAbs_Orientation::TopAbs_REVERSED
                );
                let surface = self.surface_data(&face_shape);
                let collapsed = match surface.as_ref() {
                    Some(surface) => match surface {
                        SurfaceData::Cylinder { .. }
                        | SurfaceData::Sphere { .. }
                        | SurfaceData::Torus { .. } => {
                            offset_passes_curvature(surface, thickness, reversed)
                        }
                        // A cone's apex is a curvature singularity (and OCCT
                        // handles its smooth part), so leave it to the null
                        // guard rather than sampling near the apex.
                        SurfaceData::Plane { .. } | SurfaceData::Cone { .. } => false,
                        _ => {
                            sampled_offset_passes_curvature(self, &face_shape, thickness, reversed)
                        }
                    },
                    None => {
                        sampled_offset_passes_curvature(self, &face_shape, thickness, reversed)
                    }
                };
                if collapsed {
                    return Err(OcctError::InvalidInput {
                        what: "make_thickness: thickness exceeds the local radius of curvature",
                    }
                    .into());
                }
            }
            explorer.pin_mut().Next();
        }
        let thickened = crate::shape_ops::thick_solid(inner, &list, thickness, tolerance);
        let Some(thickened) = thickened.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "make_thickness",
            }
            .into());
        };
        Ok(erase_checked(thickened)?)
    }

    fn draft_angle(
        &self,
        shape: &Shape,
        faces: &[Shape],
        direction: Vector3,
        angle: f64,
        neutral_point: Vector3,
        neutral_normal: Vector3,
    ) -> Result<Shape, GeomError> {
        if !angle.is_finite() || angle == 0.0 {
            return Err(OcctError::InvalidInput {
                what: "draft_angle needs a non-zero finite angle",
            }
            .into());
        }
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut list = ffi::top_tools::new_list_of_shape();
        for face in faces {
            let face_occt = downcast(face)?;
            let face_guard = face_occt.borrow();
            let face_inner = face_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null face" })?;
            if !is_face(face_inner) {
                return Err(OcctError::InvalidInput {
                    what: "draft_angle needs faces",
                }
                .into());
            }
            let _ = list.pin_mut().Append(face_inner);
        }
        let pull = ffi::gp::gp_Dir_new(direction.x, direction.y, direction.z);
        let normal = ffi::gp::gp_Dir_new(neutral_normal.x, neutral_normal.y, neutral_normal.z);
        let origin = ffi::gp::new_point(neutral_point.x, neutral_point.y, neutral_point.z);
        let plane = ffi::gp::gp_Pln_new(&origin, &normal);
        let progress = ffi::message::Message_ProgressRange_new();
        let result = ffi::b_rep_offset_api::BRepOffsetAPI_DraftAngle_build_shape(
            inner, &list, &pull, angle, &plane, &progress,
        )
        .map_err(|error| occt_exception("draft_angle", error))?;
        Ok(erase(&result))
    }

    fn section(&self, a: &Shape, b: &Shape) -> Result<Shape, GeomError> {
        let a_occt = downcast(a)?;
        let b_occt = downcast(b)?;
        let a_guard = a_occt.borrow();
        let b_guard = b_occt.borrow();
        let sa = a_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let sb = b_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let section = crate::shape_ops::section(sa, sb);
        let Some(section) = section.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "section",
            }
            .into());
        };
        Ok(erase(section))
    }

    fn slice(
        &self,
        shape: &Shape,
        direction: Vector3,
        distance: f64,
    ) -> Result<Vec<Shape>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let sliced = crate::shape_ops::slice(inner, direction.x, direction.y, direction.z, distance);
        let Some(sliced) = sliced.as_ref() else {
            return Err(OcctError::NotDone { operation: "slice" }.into());
        };
        let wires = sub_shape_map(sliced, TopAbs_ShapeEnum::TopAbs_WIRE);
        Ok((1..=wires.Extent())
            .map(|index| erase(wires.FindKey(index)))
            .collect())
    }

    fn general_fuse(
        &self,
        shapes: &[Shape],
        tolerance: f64,
    ) -> Result<(Shape, Vec<Vec<Shape>>), GeomError> {
        if shapes.is_empty() {
            return Err(OcctError::InvalidInput {
                what: "general fuse needs at least one shape",
            }
            .into());
        }
        let tolerance = if tolerance.is_finite() && tolerance > 0.0 {
            tolerance
        } else {
            0.0
        };
        let mut list = ffi::top_tools::new_list_of_shape();
        for shape in shapes {
            let occt = downcast(shape)?;
            let guard = occt.borrow();
            let inner = guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null shape" })?;
            let _ = list.pin_mut().Append(inner);
        }
        let Some((fused, parts)) = crate::shape_ops::general_fuse_parts(&list, tolerance) else {
            return Err(OcctError::NotDone {
                operation: "general_fuse",
            }
            .into());
        };
        let Some(fused) = fused.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "general_fuse",
            }
            .into());
        };
        // `parts` is one entry per input, in input order: the split pieces of the
        // inputs the fuse touched, and nothing for the ones it left alone.
        let split = parts
            .iter()
            .map(|part| {
                part.as_ref()
                    .and_then(|part| part.as_ref())
                    .map(top_level_parts)
                    .unwrap_or_default()
            })
            .collect();
        Ok((erase(fused), split))
    }

    fn split_shape(
        &self,
        shape: &Shape,
        tools: &[(Shape, Shape)],
        check_interior: bool,
    ) -> Result<(Vec<Shape>, Vec<Shape>), GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;

        let mut cutters = ffi::top_tools::new_list_of_shape();
        let mut faces = ffi::top_tools::new_list_of_shape();
        for (cutter, face) in tools {
            let cutter_occt = downcast(cutter)?;
            let cutter_guard = cutter_occt.borrow();
            let cutter_inner = cutter_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null tool" })?;
            let face_occt = downcast(face)?;
            let face_guard = face_occt.borrow();
            let face_inner = face_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null face" })?;
            let _ = cutters.pin_mut().Append(cutter_inner);
            let _ = faces.pin_mut().Append(face_inner);
        }

        let mut direct = ffi::top_tools::new_list_of_shape();
        let mut left = ffi::top_tools::new_list_of_shape();
        if !crate::shape_ops::split_shape(
            inner,
            &cutters,
            &faces,
            check_interior,
            direct.pin_mut(),
            left.pin_mut(),
        ) {
            return Err(OcctError::NotDone {
                operation: "split_shape",
            }
            .into());
        }
        Ok((collect_list(&direct), collect_list(&left)))
    }

    fn optimal_bounds(
        &self,
        shape: &Shape,
        use_triangulation: bool,
        use_tolerance: bool,
    ) -> Option<(Vector3, Vector3)> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        crate::shape_ops::optimal_box(inner, use_triangulation, use_tolerance)
    }

    fn same_shape(&self, a: &Shape, b: &Shape) -> bool {
        let (Ok(a_occt), Ok(b_occt)) = (downcast(a), downcast(b)) else {
            return a.is_same(b);
        };
        let a_guard = a_occt.borrow();
        let b_guard = b_occt.borrow();
        match (a_guard.as_ref(), b_guard.as_ref()) {
            (Some(a_inner), Some(b_inner)) => a_inner.IsSame(b_inner),
            _ => a.is_same(b),
        }
    }

    fn element_kind(&self, shape: &Shape) -> Option<ElementKind> {
        match crate::part_ops::shape_kind(shape)? {
            "Solid" => Some(ElementKind::Solid),
            "Shell" => Some(ElementKind::Shell),
            "Face" => Some(ElementKind::Face),
            "Wire" => Some(ElementKind::Wire),
            "Edge" => Some(ElementKind::Edge),
            "Vertex" => Some(ElementKind::Vertex),
            _ => None,
        }
    }

    fn count_sub_shapes(&self, shape: &Shape, kind: &str) -> Result<usize, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        if inner.IsNull() {
            return Ok(0);
        }
        // Upstream's `countSubShapes("SubShape")` counts the direct children, not
        // every descendant; every other spelling counts that sub-shape kind.
        if kind == "SubShape" {
            let mut count = 0;
            let mut iterator = ffi::topo_ds::TopoDS_Iterator_new(inner);
            while iterator.More() {
                count += 1;
                iterator.pin_mut().Next();
            }
            return Ok(count.max(0) as usize);
        }
        let Some(occt_kind) = count_kind(kind) else {
            return Ok(0);
        };
        Ok(sub_shape_map(inner, occt_kind).Extent() as usize)
    }

    fn is_degenerate(&self, edge: &Shape) -> Result<bool, GeomError> {
        let occt = downcast(edge)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        if !is_edge(inner) {
            return Err(OcctError::InvalidInput {
                what: "not an edge",
            }
            .into());
        }
        Ok(ffi::b_rep::BRep_Tool::Degenerated(TopoDS::Edge(inner)))
    }

    fn is_seam(&self, edge: &Shape, face: &Shape) -> Result<bool, GeomError> {
        let edge_occt = downcast(edge)?;
        let face_occt = downcast(face)?;
        let edge_guard = edge_occt.borrow();
        let face_guard = face_occt.borrow();
        let edge_inner = edge_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        let face_inner = face_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null face" })?;
        if !is_edge(edge_inner) {
            return Err(OcctError::InvalidInput {
                what: "not an edge",
            }
            .into());
        }
        if !is_face(face_inner) {
            return Err(OcctError::InvalidInput { what: "not a face" }.into());
        }
        Ok(ffi::b_rep::BRep_Tool_IsClosed_edge_face(
            TopoDS::Edge(edge_inner),
            TopoDS::Face(face_inner),
        ))
    }

    fn edge_parameter_range(&self, edge: &Shape) -> Result<(f64, f64), GeomError> {
        let occt = downcast(edge)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        if !is_edge(inner) {
            return Err(OcctError::InvalidInput {
                what: "not an edge",
            }
            .into());
        }
        let (mut first, mut last) = (0.0, 0.0);
        ffi::b_rep::BRep_Tool::Range(TopoDS::Edge(inner), &mut first, &mut last);
        Ok((first, last))
    }

    fn face_parameter_range(&self, face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        let occt = downcast(face)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null face" })?;
        if !is_face(inner) {
            return Err(OcctError::InvalidInput { what: "not a face" }.into());
        }
        let (mut u0, mut u1, mut v0, mut v1) = (0.0, 0.0, 0.0, 0.0);
        ffi::b_rep_tools::BRepTools::UVBounds(
            TopoDS::Face(inner),
            &mut u0,
            &mut u1,
            &mut v0,
            &mut v1,
        );
        Ok((u0, u1, v0, v1))
    }

    fn dist_to_shape(&self, first: &Shape, second: &Shape) -> Result<ShapeDistance, GeomError> {
        let first_occt = downcast(first)?;
        let second_occt = downcast(second)?;
        let first_guard = first_occt.borrow();
        let second_guard = second_occt.borrow();
        let first_inner = first_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let second_inner = second_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let dist = ffi::b_rep_extrema::BRepExtrema_DistShapeShape_new(first_inner, second_inner);
        if !dist.IsDone() || dist.NbSolution() < 1 {
            return Err(OcctError::NotDone {
                operation: "dist_to_shape",
            }
            .into());
        }
        let p1 = ffi::b_rep_extrema::BRepExtrema_DistShapeShape_point_on_shape1(&dist, 1);
        let p2 = ffi::b_rep_extrema::BRepExtrema_DistShapeShape_point_on_shape2(&dist, 1);
        Ok(ShapeDistance {
            distance: dist.Value(),
            first: Vector3::new(p1.X(), p1.Y(), p1.Z()),
            second: Vector3::new(p2.X(), p2.Y(), p2.Z()),
        })
    }

    fn is_closed(&self, shape: &Shape) -> Result<bool, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        Ok(policy::is_closed(inner))
    }

    fn shape_tolerance(&self, shape: &Shape) -> Result<f64, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        Ok(policy::shape_tolerance(inner))
    }

    fn is_inside(
        &self,
        shape: &Shape,
        point: Vector3,
        tolerance: f64,
        check_face: bool,
    ) -> Result<bool, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        policy::is_inside(inner, point, tolerance, check_face).map_err(GeomError::from)
    }

    fn is_partner(&self, first: &Shape, second: &Shape) -> Result<bool, GeomError> {
        let first_occt = downcast(first)?;
        let second_occt = downcast(second)?;
        let first_guard = first_occt.borrow();
        let second_guard = second_occt.borrow();
        match (first_guard.as_ref(), second_guard.as_ref()) {
            (Some(a), Some(b)) => Ok(a.IsPartner(b)),
            _ => Ok(false),
        }
    }

    fn complement(&self, shape: &Shape) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let complemented = policy::complement(inner)?;
        Ok(erase(&complemented))
    }

    fn transform_geometry(
        &self,
        shape: &Shape,
        matrix: &Matrix4,
        copy: bool,
    ) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let m = &matrix.m;
        if m[12].abs() > 1e-12
            || m[13].abs() > 1e-12
            || m[14].abs() > 1e-12
            || (m[15] - 1.0).abs() > 1e-12
        {
            return Err(OcctError::InvalidInput {
                what: "matrix is not affine",
            }
            .into());
        }
        let result = policy::transform_geometry(inner, m, copy)?;
        Ok(erase(&result))
    }

    fn global_tolerance(&self, shape: &Shape, mode: i32) -> Result<f64, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        policy::global_tolerance(inner, mode).map_err(GeomError::from)
    }

    fn fix_tolerance(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<(), GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        policy::fix_tolerance(inner, value, tolerance_shape_type(kind)).map_err(GeomError::from)
    }

    fn limit_tolerance(
        &self,
        shape: &Shape,
        minimum: f64,
        maximum: f64,
        kind: ToleranceKind,
    ) -> Result<bool, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        policy::limit_tolerance(inner, minimum, maximum, tolerance_shape_type(kind))
            .map_err(GeomError::from)
    }

    fn fix_shape(
        &self,
        shape: &Shape,
        precision: f64,
        min_tolerance: f64,
        max_tolerance: f64,
    ) -> Result<Shape, GeomError> {
        crate::part_ops::fix_shape(shape, precision, min_tolerance, max_tolerance)
    }

    fn tolerance_in(
        &self,
        shape: &Shape,
        minimum: f64,
        maximum: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let list = policy::tolerance_in(inner, minimum, maximum, tolerance_shape_type(kind))?;
        Ok(list_shapes(&list))
    }

    fn tolerance_over(
        &self,
        shape: &Shape,
        value: f64,
        kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let list = policy::tolerance_over(inner, value, tolerance_shape_type(kind))?;
        Ok(list_shapes(&list))
    }

    fn make_wires(
        &self,
        shape: &Shape,
        _op: &str,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let wires = policy::make_wires(inner, tolerance)?;
        Ok(erase(&wires))
    }

    fn remove_internal_wires(
        &self,
        shape: &Shape,
        minimum_area: f64,
    ) -> Result<(Shape, bool), GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let (result, performed) = policy::remove_internal_wires(inner, minimum_area)?;
        Ok((erase(&result), performed))
    }

    fn stl_bytes(&self, shape: &Shape, deflection: f64) -> Result<Vec<u8>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        if !deflection.is_finite() || deflection <= 0.0 {
            return Err(OcctError::InvalidInput {
                what: "the deflection is a positive number",
            }
            .into());
        }
        let bytes = crate::stl::mesh(inner, deflection)?.encode_binary();
        if bytes.is_empty() {
            return Err(OcctError::NotDone {
                operation: "stl_bytes",
            }
            .into());
        }
        Ok(bytes)
    }

    fn edge_value_at(&self, edge: &Shape, t: f64) -> Result<Vector3, GeomError> {
        let occt = downcast(edge)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        if !is_edge(inner) {
            return Err(OcctError::InvalidInput {
                what: "not an edge",
            }
            .into());
        }
        let curve = ffi::b_rep_adaptor::BRepAdaptor_Curve_new(TopoDS::Edge(inner));
        let point = ffi::b_rep_adaptor::BRepAdaptor_Curve_value(&curve, t);
        Ok(Vector3::new(point.X(), point.Y(), point.Z()))
    }

    fn edge_curvature_at(&self, edge: &Shape, t: f64) -> Result<f64, GeomError> {
        OcctBackend::edge_curvature_at(self, edge, t).ok_or_else(|| {
            OcctError::NotDone {
                operation: "edge_curvature_at",
            }
            .into()
        })
    }

    fn edge_center_of_curvature_at(&self, edge: &Shape, t: f64) -> Result<Vector3, GeomError> {
        let not_defined = || -> GeomError {
            OcctError::NotDone {
                operation: "edge_center_of_curvature_at",
            }
            .into()
        };
        let point = self.edge_value_at(edge, t)?;
        let normal = OcctBackend::edge_normal_at(self, edge, t).ok_or_else(not_defined)?;
        let curvature = OcctBackend::edge_curvature_at(self, edge, t).ok_or_else(not_defined)?;
        // A straight (or inflected) edge has no centre of curvature.
        if curvature.abs() <= f64::EPSILON {
            return Err(not_defined());
        }
        Ok(point.add(&normal.scale(1.0 / curvature)))
    }

    fn edge_derivative_at(&self, edge: &Shape, t: f64, order: i32) -> Result<Vector3, GeomError> {
        OcctBackend::edge_derivatives_at(self, edge, t, order).ok_or_else(|| {
            OcctError::NotDone {
                operation: "edge_derivative_at",
            }
            .into()
        })
    }

    fn face_value_at(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let occt = downcast(face)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null face" })?;
        if !is_face(inner) {
            return Err(OcctError::InvalidInput { what: "not a face" }.into());
        }
        let surface = ffi::b_rep_adaptor::BRepAdaptor_Surface_new(TopoDS::Face(inner));
        let point = ffi::b_rep_adaptor::BRepAdaptor_Surface_value(&surface, u, v);
        Ok(Vector3::new(point.X(), point.Y(), point.Z()))
    }

    fn face_normal_at(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        OcctBackend::face_normal_at(self, face, u, v).ok_or_else(|| {
            OcctError::NotDone {
                operation: "face_normal_at",
            }
            .into()
        })
    }

    fn face_curvature_at(&self, face: &Shape, u: f64, v: f64) -> Result<(f64, f64), GeomError> {
        OcctBackend::face_curvature_at(self, face, u, v).ok_or_else(|| {
            OcctError::NotDone {
                operation: "face_curvature_at",
            }
            .into()
        })
    }

    fn face_derivative_at(
        &self,
        face: &Shape,
        u: f64,
        v: f64,
        order: i32,
    ) -> Result<(Vector3, Vector3), GeomError> {
        OcctBackend::face_derivatives_at(self, face, u, v, order).ok_or_else(|| {
            OcctError::NotDone {
                operation: "face_derivative_at",
            }
            .into()
        })
    }

    fn edge_first_vertex(&self, edge: &Shape) -> Result<Shape, GeomError> {
        crate::part_ops::edge_first_vertex(edge).ok_or_else(|| {
            OcctError::NotDone {
                operation: "edge_first_vertex",
            }
            .into()
        })
    }

    fn edge_last_vertex(&self, edge: &Shape) -> Result<Shape, GeomError> {
        crate::part_ops::edge_last_vertex(edge).ok_or_else(|| {
            OcctError::NotDone {
                operation: "edge_last_vertex",
            }
            .into()
        })
    }

    fn face_curve_on_surface(
        &self,
        face: &Shape,
        edge: &Shape,
    ) -> Result<Option<Bspline2dData>, GeomError> {
        let Some(state) = OcctBackend::edge_pcurve_state(self, edge, face) else {
            return Ok(None);
        };
        Ok(Some(Bspline2dData {
            degree: state.degree,
            periodic: state.periodic,
            rational: state.rational,
            poles: state.poles.iter().map(|pole| (pole.x, pole.y)).collect(),
            weights: state.weights,
            knots: state.knots,
            multiplicities: state.mults,
            first_parameter: state.first_parameter,
            last_parameter: state.last_parameter,
        }))
    }

    fn face_uv_nodes(&self, face: &Shape) -> Result<Vec<(f64, f64)>, GeomError> {
        let occt = downcast(face)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null face" })?;
        if !is_face(inner) {
            return Err(OcctError::InvalidInput { what: "not a face" }.into());
        }
        let mut location = ffi::top_loc::Location_new();
        let handle = ffi::b_rep::BRep_Tool_Triangulation(TopoDS::Face(inner), location.pin_mut());
        if handle.IsNull() {
            return Err(OcctError::NotDone {
                operation: "face_uv_nodes",
            }
            .into());
        }
        let triangulation = ffi::poly::Handle_Poly_Triangulation_Get(&handle).map_err(|_| {
            OcctError::InvalidInput {
                what: "null triangulation",
            }
        })?;
        if !triangulation.HasUVNodes() {
            return Err(OcctError::NotDone {
                operation: "face_uv_nodes",
            }
            .into());
        }
        let mut nodes = Vec::with_capacity(triangulation.NbNodes().max(0) as usize);
        for index in 1..=triangulation.NbNodes() {
            let uv = ffi::poly::Poly_Triangulation_UV(triangulation, index);
            let Some(uv) = uv.as_ref() else {
                continue;
            };
            nodes.push((uv.X(), uv.Y()));
        }
        Ok(nodes)
    }

    fn face_is_part_of_domain(
        &self,
        face: &Shape,
        u: f64,
        v: f64,
    ) -> Result<bool, GeomError> {
        crate::part_ops::face_is_part_of_domain(face, u, v)
    }

    fn face_validate(&self, face: &Shape) -> Result<Shape, GeomError> {
        crate::part_ops::validate_face(face)
    }

    fn surface_bounds(&self, face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        OcctBackend::face_surface_bounds(self, face).ok_or_else(|| {
            OcctError::NotDone {
                operation: "surface_bounds",
            }
            .into()
        })
    }

    fn surface_periodicity(
        &self,
        face: &Shape,
    ) -> Result<(bool, bool, f64, f64), GeomError> {
        OcctBackend::face_surface_periodicity(self, face).ok_or_else(|| {
            OcctError::NotDone {
                operation: "surface_periodicity",
            }
            .into()
        })
    }

    fn surface_parameter(
        &self,
        face: &Shape,
        point: Vector3,
    ) -> Result<(f64, f64), GeomError> {
        crate::part_ops::face_parameter(face, point)
    }

    fn surface_curvature(
        &self,
        face: &Shape,
        u: f64,
        v: f64,
    ) -> Result<(f64, f64), GeomError> {
        OcctBackend::face_curvature_at(self, face, u, v).ok_or_else(|| {
            GeomError::from(OcctError::NotDone {
                operation: "surface_curvature",
            })
        })
    }

    fn surface_normal(&self, face: &Shape, u: f64, v: f64) -> Result<Vector3, GeomError> {
        let normal = OcctBackend::face_normal_at(self, face, u, v).ok_or_else(|| {
            GeomError::from(OcctError::NotDone {
                operation: "surface_normal",
            })
        })?;
        // `face_normal_at` applies the face orientation; the surface's own normal
        // is the outward face normal un-flipped on a reversed face.
        Ok(if self.orientation(face) == Some("Reversed") {
            normal.neg()
        } else {
            normal
        })
    }

    fn edge_discretize(
        &self,
        edge: &Shape,
        mode: i32,
        value: f64,
        curvature: f64,
        minimum: i32,
        first: f64,
        last: f64,
    ) -> Result<Vec<Vector3>, GeomError> {
        let occt = downcast(edge)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        if !is_edge(inner) {
            return Err(OcctError::InvalidInput {
                what: "not an edge",
            }
            .into());
        }
        let points = crate::part_ops::edge_discretize(inner, mode, value, curvature, minimum, first, last);
        if points.is_empty() {
            return Err(OcctError::NotDone {
                operation: "edge_discretize",
            }
            .into());
        }
        Ok(points)
    }

    fn edge_parameter_by_length(
        &self,
        edge: &Shape,
        length: f64,
        tolerance: f64,
    ) -> Result<f64, GeomError> {
        let occt = downcast(edge)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        if !is_edge(inner) {
            return Err(OcctError::InvalidInput {
                what: "not an edge",
            }
            .into());
        }
        let parameter = crate::part_ops::edge_parameter_by_length(inner, length, tolerance);
        if !parameter.is_finite() {
            return Err(OcctError::InvalidInput {
                what: "value out of range",
            }
            .into());
        }
        Ok(parameter)
    }

    fn shell_free_edges(&self, shell: &Shape) -> Result<Shape, GeomError> {
        let occt = downcast(shell)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shell" })?;
        let free = crate::part_ops::shell_free_edges(inner).map_err(GeomError::from)?;
        match free.as_ref() {
            Some(free) => Ok(erase(free)),
            None => Err(OcctError::NotDone {
                operation: "shell_free_edges",
            }
            .into()),
        }
    }

    fn bspline_surface_interpolate(
        &self,
        rows: &[Vec<Vector3>],
    ) -> Result<BsplineSurfaceData, GeomError> {
        crate::part_ops::bspline_surface_interpolate(rows)
    }

    fn bspline_surface_face(&self, rows: &[Vec<Vector3>]) -> Result<Shape, GeomError> {
        let face = crate::part_ops::bspline_surface_face_from_points(rows)?;
        let Some(face) = face.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "bspline_surface_face",
            }
            .into());
        };
        Ok(erase(face))
    }

    fn is_equal(&self, a: &Shape, b: &Shape) -> Result<bool, GeomError> {
        let a_occt = downcast(a)?;
        let b_occt = downcast(b)?;
        let a_guard = a_occt.borrow();
        let b_guard = b_occt.borrow();
        match (a_guard.as_ref(), b_guard.as_ref()) {
            (Some(a_inner), Some(b_inner)) => Ok(a_inner.IsEqual(b_inner)),
            _ => Ok(false),
        }
    }

    fn copy_shape(&self, shape: &Shape) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        if inner.IsNull() {
            return Err(OcctError::InvalidInput { what: "null shape" }.into());
        }
        let mut copier = ffi::b_rep_builder_api::BRepBuilderAPI_Copy_new(inner, true, false);
        if !copier.IsDone() {
            return Err(OcctError::NotDone {
                operation: "copy_shape",
            }
            .into());
        }
        Ok(erase(copier.pin_mut().Shape()))
    }

    fn shape_hash(&self, shape: &Shape) -> Result<u64, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        if inner.IsNull() {
            return Ok(0);
        }
        // Same TShape pointer and location as the old `fc_shape_hash`, but the
        // pointer is re-hashed with a deterministic hasher before the boost
        // combine. Only `IsSame => same hash` matters, so the exact value is not
        // asserted anywhere.
        let ptr = ffi::topo_ds::TopoDS_Shape_t_shape_ptr(inner);
        let mut hasher = DefaultHasher::new();
        ptr.hash(&mut hasher);
        let mut hash = hasher.finish();
        let location = inner.Location().HashCode() as u64;
        hash ^= location
            .wrapping_add(0x9e3779b97f4a7c15u64)
            .wrapping_add(hash.wrapping_shl(6))
            .wrapping_add(hash.wrapping_shr(2));
        Ok(hash)
    }

    fn brep_string(&self, shape: &Shape) -> Result<String, GeomError> {
        let bytes = crate::shape::write_brep(shape)
            .ok_or(OcctError::InvalidInput { what: "BRep serialisation" })?;
        String::from_utf8(bytes).map_err(|_| {
            OcctError::Exception {
                operation: "brep_string",
                message: "the kernel answered BREP text that is not UTF-8".to_string(),
            }
            .into()
        })
    }

    fn from_brep_string(&self, brep: &str) -> Result<Shape, GeomError> {
        crate::shape::read_brep(brep.as_bytes())
            .ok_or_else(|| OcctError::InvalidInput { what: "BRep text" }.into())
    }

    fn dump_string(&self, shape: &Shape) -> Result<String, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        if inner.IsNull() {
            return Err(OcctError::InvalidInput { what: "null shape" }.into());
        }
        Ok(ffi::b_rep_tools::dump_to_string(inner))
    }

    fn brep_binary(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut bytes = Vec::new();
        ffi::bin_tools::write_bytes(inner, &mut bytes);
        if bytes.is_empty() {
            return Err(OcctError::NotDone {
                operation: "brep_binary",
            }
            .into());
        }
        Ok(bytes)
    }

    fn from_brep_binary(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        let shape = ffi::bin_tools::read_bytes(bytes);
        if shape.is_null() {
            return Err(OcctError::InvalidInput {
                what: "binary BREP",
            }
            .into());
        }
        Ok(Shape::new(crate::shape::OcctShape(shape)))
    }

    fn step_bytes(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut writer = ffi::step_control::STEPControl_Writer_new();
        let status = ffi::step_control::transfer_shape(writer.pin_mut(), inner).map_err(|e| {
            OcctError::Exception {
                operation: "step_bytes",
                message: e.what().to_string(),
            }
        })?;
        if status != ffi::if_select::IFSelect_ReturnStatus::IFSelect_RetDone {
            return Err(OcctError::NotDone {
                operation: "step_bytes",
            }
            .into());
        }
        let mut bytes = Vec::new();
        let status = ffi::step_control::write_step_stream(writer.pin_mut(), &mut bytes).map_err(
            |e| OcctError::Exception {
                operation: "step_bytes",
                message: e.what().to_string(),
            },
        )?;
        if status != ffi::if_select::IFSelect_ReturnStatus::IFSelect_RetDone {
            return Err(OcctError::NotDone {
                operation: "step_bytes",
            }
            .into());
        }
        Ok(bytes)
    }

    fn from_step_bytes(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        let mut reader = ffi::step_control::STEPControl_Reader_new();
        let status = ffi::step_control::read_step_stream(
            reader.pin_mut(),
            "buffer.step".to_string(),
            bytes,
        )
        .map_err(|e| OcctError::Exception {
            operation: "from_step_bytes",
            message: e.what().to_string(),
        })?;
        if status != ffi::if_select::IFSelect_ReturnStatus::IFSelect_RetDone {
            return Err(OcctError::InvalidInput {
                what: "STEP bytes",
            }
            .into());
        }
        let progress = ffi::message::Message_ProgressRange_new();
        reader
            .pin_mut()
            .TransferRoots(&progress)
            .map_err(|e| OcctError::Exception {
                operation: "from_step_bytes",
                message: e.what().to_string(),
            })?;
        let shape = ffi::step_control::one_shape_step(&reader).map_err(|e| OcctError::Exception {
            operation: "from_step_bytes",
            message: e.what().to_string(),
        })?;
        if shape.is_null() {
            return Err(OcctError::NotDone {
                operation: "from_step_bytes",
            }
            .into());
        }
        Ok(Shape::new(crate::shape::OcctShape(shape)))
    }

    fn iges_bytes(&self, shape: &Shape) -> Result<Vec<u8>, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut writer = ffi::iges_control::IGESControl_Writer_new();
        let progress = ffi::message::Message_ProgressRange_new();
        if !writer.pin_mut().AddShape(inner, &progress) {
            return Err(OcctError::NotDone {
                operation: "iges_bytes",
            }
            .into());
        }
        writer.pin_mut().ComputeModel();
        let mut bytes = Vec::new();
        if !ffi::iges_control::write_iges_stream(writer.pin_mut(), &mut bytes) {
            return Err(OcctError::NotDone {
                operation: "iges_bytes",
            }
            .into());
        }
        Ok(bytes)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn from_iges_bytes(&self, bytes: &[u8]) -> Result<Shape, GeomError> {
        // OCCT's `IGESSelect_WorkLibrary` implements `ReadFile` but **not**
        // `ReadStream` (unlike STEP's), so IGES cannot be read from a memory
        // stream: `ReadStream` falls back to the base-class default and fails.
        // Stage the bytes in a temporary file and use `ReadFile`. The reader
        // loads the model into memory during `ReadFile`, so the file is removed
        // as soon as that returns.
        let stamp = crate::iges_stamp::stamp();
        let mut path = std::env::temp_dir();
        path.push(format!("ferrocad-iges-{}-{stamp}.igs", std::process::id()));
        std::fs::write(&path, bytes).map_err(|_error| {
            GeomError::from(OcctError::InvalidInput {
                what: "could not stage the IGES bytes for reading",
            })
        })?;

        let mut reader = ffi::iges_control::IGESControl_Reader_new();
        let status =
            ffi::iges_control::read_iges(reader.pin_mut(), path.to_string_lossy().into_owned());
        let _ = std::fs::remove_file(&path);
        if status != ffi::if_select::IFSelect_ReturnStatus::IFSelect_RetDone {
            return Err(OcctError::InvalidInput { what: "IGES bytes" }.into());
        }
        let progress = ffi::message::Message_ProgressRange_new();
        reader.pin_mut().TransferRoots(&progress);
        let shape = ffi::iges_control::one_shape_iges(&reader);
        if shape.is_null() {
            return Err(OcctError::NotDone {
                operation: "from_iges_bytes",
            }
            .into());
        }
        Ok(Shape::new(crate::shape::OcctShape(shape)))
    }

    #[allow(clippy::too_many_arguments)]
    fn make_evolved(
        &self,
        spine: &Shape,
        profile: &Shape,
        join: i32,
        axe_profile: bool,
        solid: bool,
        profile_on_spine: bool,
        tolerance: f64,
    ) -> Result<Shape, GeomError> {
        // The shim casts the profile to a `TopoDS_Wire`; a non-wire would throw a
        // C++ exception across the bridge, so reject it here. The spine may be a
        // wire or a face (the kernel's own accepted inputs).
        if self.shape_type(profile) != Some("Wire") {
            return Err(OcctError::InvalidInput {
                what: "a profile wire",
            }
            .into());
        }
        if !matches!(self.shape_type(spine), Some("Wire") | Some("Face")) {
            return Err(OcctError::InvalidInput {
                what: "a spine wire or face",
            }
            .into());
        }
        let spine_occt = downcast(spine)?;
        let spine_guard = spine_occt.borrow();
        let spine_inner = spine_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null spine" })?;
        let profile_occt = downcast(profile)?;
        let profile_guard = profile_occt.borrow();
        let profile_inner = profile_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput {
                what: "null profile",
            })?;
        let join = match join {
            1 => ffi::geom_abs::GeomAbs_JoinType::GeomAbs_Tangent,
            2 => ffi::geom_abs::GeomAbs_JoinType::GeomAbs_Intersection,
            _ => ffi::geom_abs::GeomAbs_JoinType::GeomAbs_Arc,
        };
        let mut maker = ffi::b_rep_offset_api::BRepOffsetAPI_MakeEvolved_new(
            spine_inner,
            profile_inner,
            join,
            axe_profile,
            solid,
            profile_on_spine,
            tolerance,
        );
        let shape = ffi::b_rep_offset_api::BRepOffsetAPI_MakeEvolved_shape(maker.pin_mut())
            .map_err(|e| occt_exception("make_evolved", e))?;
        Ok(erase_checked(&shape)?)
    }

    #[allow(clippy::too_many_arguments)]
    fn reflect_lines(
        &self,
        shape: &Shape,
        view: Vector3,
        position: Vector3,
        up: Vector3,
        edge_type: &str,
        visible: bool,
        on_shape: bool,
    ) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut reflect = ffi::hlr_appli::HLRAppli_ReflectLines_new(inner);
        reflect.pin_mut().SetAxes(
            view.x, view.y, view.z, position.x, position.y, position.z, up.x, up.y, up.z,
        );
        ffi::hlr_appli::HLRAppli_ReflectLines_perform(reflect.pin_mut())
            .map_err(|e| occt_exception("reflect_lines", e))?;
        let kind = match edge_type {
            "IsoLine" => ffi::hlr_appli::HLRBRep_TypeOfResultingEdge::HLRBRep_IsoLine,
            "Rg1Line" => ffi::hlr_appli::HLRBRep_TypeOfResultingEdge::HLRBRep_Rg1Line,
            "RgNLine" => ffi::hlr_appli::HLRBRep_TypeOfResultingEdge::HLRBRep_RgNLine,
            "Sharp" => ffi::hlr_appli::HLRBRep_TypeOfResultingEdge::HLRBRep_Sharp,
            _ => ffi::hlr_appli::HLRBRep_TypeOfResultingEdge::HLRBRep_OutLine,
        };
        let lines = ffi::hlr_appli::GetCompoundOf3dEdges(&reflect, kind, visible, on_shape);
        let Some(lines) = lines.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "reflect_lines",
            }
            .into());
        };
        Ok(erase(lines))
    }

    fn orientation(&self, shape: &Shape) -> Option<&'static str> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        Some(match inner.Orientation() {
            TopAbs_Orientation::TopAbs_REVERSED => "Reversed",
            TopAbs_Orientation::TopAbs_INTERNAL => "Internal",
            TopAbs_Orientation::TopAbs_EXTERNAL => "External",
            TopAbs_Orientation::TopAbs_FORWARD => "Forward",
            _ => "Forward",
        })
    }

    fn reversed(&self, shape: &Shape) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let reversed = ffi::topo_ds::Reversed(inner);
        let Some(reversed) = reversed.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "reversed",
            }
            .into());
        };
        Ok(erase(reversed))
    }

    fn with_orientation(&self, shape: &Shape, orientation: &str) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let value = match orientation {
            "Forward" => 0,
            "Reversed" => 1,
            "Internal" => 2,
            "External" => 3,
            _ => {
                return Err(OcctError::InvalidInput {
                    what: "an orientation is Forward, Reversed, Internal or External",
                }
                .into());
            }
        };
        let oriented = crate::part_ops::with_orientation(inner, value);
        let Some(oriented) = oriented.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "with_orientation",
            }
            .into());
        };
        Ok(erase(oriented))
    }

    fn remove_shapes(&self, shape: &Shape, shapes: &[Shape]) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut list = ffi::top_tools::new_list_of_shape();
        for removal in shapes {
            let removal_occt = downcast(removal)?;
            let removal_guard = removal_occt.borrow();
            let removal_inner = removal_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null shape" })?;
            let _ = list.pin_mut().Append(removal_inner);
        }
        let result = crate::shape_ops::reshape_remove(inner, &list);
        let Some(result) = result.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "remove_shapes",
            }
            .into());
        };
        Ok(erase(result))
    }

    fn split_edge(&self, edge: &Shape, parameters: &[f64]) -> Result<Shape, GeomError> {
        let occt = downcast(edge)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null edge" })?;
        if !is_edge(inner) {
            return Err(OcctError::InvalidInput {
                what: "split_edge needs an edge",
            }
            .into());
        }
        let split = crate::shape_ops::split_edge(inner, parameters);
        let Some(split) = split.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "split_edge",
            }
            .into());
        };
        Ok(erase(split))
    }

    fn replace_shapes(
        &self,
        shape: &Shape,
        replacements: &[(Shape, Shape)],
    ) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut from = ffi::top_tools::new_list_of_shape();
        let mut to = ffi::top_tools::new_list_of_shape();
        for (old, new) in replacements {
            let old_occt = downcast(old)?;
            let old_guard = old_occt.borrow();
            let old_inner = old_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null shape" })?;
            let new_occt = downcast(new)?;
            let new_guard = new_occt.borrow();
            let new_inner = new_guard
                .as_ref()
                .ok_or(OcctError::InvalidInput { what: "null shape" })?;
            let _ = from.pin_mut().Append(old_inner);
            let _ = to.pin_mut().Append(new_inner);
        }
        let result = crate::shape_ops::reshape_replace(inner, &from, &to);
        let Some(result) = result.as_ref() else {
            return Err(OcctError::NotDone {
                operation: "replace_shapes",
            }
            .into());
        };
        Ok(erase(result))
    }

    fn static_moments(&self, shape: &Shape) -> Option<[f64; 3]> {
        let occt = downcast(shape).ok()?;
        let guard = occt.borrow();
        let inner = guard.as_ref()?;
        let mut props = ffi::g_prop::GProps_new();
        ffi::b_rep_g_prop::BRepGProp::VolumeProperties(inner, props.pin_mut(), false, false, false);
        let (mut lx, mut ly, mut lz) = (0.0, 0.0, 0.0);
        props.StaticMoments(&mut lx, &mut ly, &mut lz);
        Some([lx, ly, lz])
    }

    fn place(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        let shape_occt = downcast(shape)?;
        let shape_guard = shape_occt.borrow();
        let s = shape_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let trsf = transform_from(placement);
        let mut op = ffi::b_rep_builder_api::BRepBuilderAPI_Transform_new(s, &trsf, true);
        let out = erase(op.pin_mut().Shape());
        if !op.IsDone() {
            return Err(OcctError::NotDone { operation: "place" }.into());
        }
        Ok(out)
    }

    /// A placement write: `copy = false` attaches a `TopLoc_Location` to the shape
    /// instead of rebuilding every face, edge and vertex. OCCT reads the location through
    /// every query (tessellation especially - `topology.rs` applies it per face), so the
    /// result is the same shape at a different place, and the move costs one transform
    /// rather than a copy of the whole body.
    fn moved(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        let shape_occt = downcast(shape)?;
        let shape_guard = shape_occt.borrow();
        let s = shape_guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let trsf = transform_from(placement);
        let mut op = ffi::b_rep_builder_api::BRepBuilderAPI_Transform_new(s, &trsf, false);
        let out = erase(op.pin_mut().Shape());
        if !op.IsDone() {
            return Err(OcctError::NotDone { operation: "moved" }.into());
        }
        Ok(out)
    }

    fn relocate(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        // A location already on the shape would be *replaced* by the write below, so
        // compose through a real transform instead of silently dropping it.
        if !inner.Location().IsIdentity() {
            return self.transform(shape, &placement.to_matrix());
        }
        let trsf = transform_from(placement);
        let location = ffi::top_loc::Location_from_transform(&trsf);
        // `TopoDS_Shape` keeps the location in the handle, not in the TShape, so a
        // copy carries the new placement while the identity of every sub-shape is the
        // one the caller already had.
        let mut moved = ffi::topo_ds::TopoDS_Shape_to_owned(inner);
        moved.pin_mut().set_location(&location, false);
        Ok(erase(&moved))
    }

    fn transform(&self, shape: &Shape, matrix: &Matrix4) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        let mut trsf = ffi::gp::new_transform();
        let m = &matrix.m;
        if m.len() < 16 {
            return Err(OcctError::InvalidInput {
                what: "matrix is not an affine transform",
            }
            .into());
        }
        ffi::gp::gp_Trsf_SetValues(
            trsf.pin_mut(),
            m[0], m[1], m[2], m[3],
            m[4], m[5], m[6], m[7],
            m[8], m[9], m[10], m[11],
        )
        .map_err(|_| GeomError::from(OcctError::InvalidInput {
            what: "matrix is not an affine transform",
        }))?;
        let mut op = ffi::b_rep_builder_api::BRepBuilderAPI_Transform_new(inner, &trsf, true);
        let out = erase(op.pin_mut().Shape());
        if !op.IsDone() {
            return Err(OcctError::NotDone {
                operation: "transform",
            }
            .into());
        }
        Ok(out)
    }

    fn general_transform(&self, shape: &Shape, matrix: &Matrix4) -> Result<Shape, GeomError> {
        let occt = downcast(shape)?;
        let guard = occt.borrow();
        let inner = guard
            .as_ref()
            .ok_or(OcctError::InvalidInput { what: "null shape" })?;
        // `gp_GTrsf` holds only the affine 3x4 block; reject a perspective
        // matrix instead of silently dropping its last row.
        let m = &matrix.m;
        if m[12].abs() > 1e-12
            || m[13].abs() > 1e-12
            || m[14].abs() > 1e-12
            || (m[15] - 1.0).abs() > 1e-12
        {
            return Err(OcctError::InvalidInput {
                what: "matrix is not affine",
            }
            .into());
        }
        let mut transform = ffi::gp::new_gp_GTrsf();
        for row in 1..=3 {
            for column in 1..=4 {
                let value = m[((row - 1) * 4 + (column - 1)) as usize];
                transform.pin_mut().SetValue(row, column, value);
            }
        }
        let mut op = ffi::b_rep_builder_api::BRepBuilderAPI_GTransform_new(
            inner,
            transform.as_ref().unwrap(),
            true,
        );
        if !op.IsDone() {
            return Err(OcctError::NotDone {
                operation: "general_transform",
            }
            .into());
        }
        let result = op.pin_mut().Shape();
        if result.IsNull() {
            return Err(OcctError::NotDone {
                operation: "general_transform",
            }
            .into());
        }
        Ok(erase(result))
    }

    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape> {
        // Positional fallback only: `FaceN`/`EdgeN` -> the N-th sub-shape. Stable
        // *named* resolution needs the lineage mapper (a later slice); this mirrors
        // FreeCAD's behaviour when no element map is available.
        let shape_occt = downcast(shape).ok()?;
        let shape_guard = shape_occt.borrow();
        let s = shape_guard.as_ref()?;
        let (kind, index) = parse_sub_name(name)?;
        let map = sub_shape_map(s, kind);
        if index >= 1 && index <= map.Extent() {
            Some(erase(map.FindKey(index)))
        } else {
            None
        }
    }

    fn save_shape(&self, shape: &Shape) -> Vec<u8> {
        crate::shape::write_brep(shape).unwrap_or_default()
    }

    fn load_shape(&self, bytes: &[u8]) -> Option<Shape> {
        crate::shape::read_brep(bytes)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::BOOLEANS
            | Capabilities::FILLET
            | Capabilities::CHAMFER
            | Capabilities::TESSELLATION
            | Capabilities::TOPOLOGY
    }

    fn tessellate(
        &self,
        shape: &Shape,
        options: &TessellationOptions,
    ) -> Result<Tessellation, GeomError> {
        topology::tessellate(shape, options)
    }

    fn elements(&self, shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
        topology::elements(shape, kind)
    }

    fn ancestors(&self, shape: &Shape, element: &ElementRef, kind: ElementKind) -> Vec<ElementRef> {
        topology::ancestors(shape, element, kind)
    }

    fn continuity(&self, shape: &Shape, a: &ElementRef, b: &ElementRef) -> Option<Continuity> {
        topology::continuity(shape, a, b)
    }

    fn chamfer(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        d1: f64,
        d2: Option<f64>,
    ) -> Result<OpResult, GeomError> {
        topology::chamfer(shape, edges, d1, d2)
    }

    fn bspline_edit(
        &self,
        curve: &NurbsCurve,
        edit: &BsplineEdit,
    ) -> Result<NurbsCurve, GeomError> {
        let Some(state) = self.bspline_edit_state(
            curve.poles(),
            curve.weights(),
            curve.knots(),
            curve.mults(),
            curve.degree(),
            curve.is_periodic(),
            !curve.is_rational(),
            edit,
        ) else {
            // A refused `RemoveKnot` is upstream's `False`, not an error: answer
            // the unchanged curve so the caller can compare states.
            if matches!(edit, BsplineEdit::RemoveKnot { .. }) {
                return Ok(curve.clone());
            }
            return Err(OcctError::NotDone {
                operation: "bspline_edit",
            }
            .into());
        };

        // Rebuild the value from the state OCCT reports, never from the input: a
        // mutator may add poles, raise the degree or reparameterise the knots.
        let rebuilt = if state.periodic {
            NurbsCurve::new_periodic(
                state.degree,
                state.knots,
                state.mults,
                state.poles,
                state.weights,
            )
        } else {
            NurbsCurve::new(
                state.degree,
                state.knots,
                state.mults,
                state.poles,
                state.weights,
            )
        };
        match rebuilt {
            Ok(curve) => Ok(curve),
            Err(_) => Err(OcctError::NotDone {
                operation: "bspline_edit",
            }
            .into()),
        }
    }

    fn classify(&self, error: &GeomError) -> FailureKind {
        // The whole OCCT mapping lives in `error.rs` so it can be audited and
        // unit-tested in one place; this backend's job is simply to opt in.
        crate::error::classify(error)
    }

    fn kernel_name(&self) -> &'static str {
        "OCCT"
    }
}

/// Which operation a reusable upstream-style operation object is configured for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CutOperation {
    Cut,
    Fuse,
    Common,
}

impl CutOperation {
    /// The `BOPAlgo_Operation` this operation selects on the shared object.
    fn code(self) -> ffi::bop_algo::BOPAlgo_Operation {
        match self {
            CutOperation::Cut => ffi::bop_algo::BOPAlgo_Operation::BOPAlgo_CUT,
            CutOperation::Fuse => ffi::bop_algo::BOPAlgo_Operation::BOPAlgo_FUSE,
            CutOperation::Common => ffi::bop_algo::BOPAlgo_Operation::BOPAlgo_COMMON,
        }
    }

    /// The operation's name, for diagnostics.
    fn label(self) -> &'static str {
        match self {
            CutOperation::Cut => "cut",
            CutOperation::Fuse => "fuse",
            CutOperation::Common => "common",
        }
    }
}

/// The `TopAbs_ShapeEnum` value upstream's `ShapeTypeFromPyType` picks for a
/// `Part.Shape` subclass, as the integer the sibling bridge takes.
///
/// cxx exposes a shared enum as a transparent struct, so its `repr` field is the
/// OCCT discriminant (`TopAbs_SHAPE` is 8, `TopAbs_VERTEX` 7, …).
fn tolerance_shape_type(kind: ToleranceKind) -> TopAbs_ShapeEnum {
    match kind {
        ToleranceKind::All => TopAbs_ShapeEnum::TopAbs_SHAPE,
        ToleranceKind::Solid => TopAbs_ShapeEnum::TopAbs_SOLID,
        ToleranceKind::Shell => TopAbs_ShapeEnum::TopAbs_SHELL,
        ToleranceKind::Face => TopAbs_ShapeEnum::TopAbs_FACE,
        ToleranceKind::Wire => TopAbs_ShapeEnum::TopAbs_WIRE,
        ToleranceKind::Edge => TopAbs_ShapeEnum::TopAbs_EDGE,
        ToleranceKind::Vertex => TopAbs_ShapeEnum::TopAbs_VERTEX,
    }
}

/// Whether the adaptive `Eps` volume call is known to be unreliable on `shape`.
///
/// It mis-integrates a B-spline (or ruled) face and a spindle torus — the minor
/// radius larger than the major, which a fillet on a small cylinder produces.
/// Gauss-Kronrod with span splitting is accurate for those. A normal torus (a
/// Villarceau shape) and elementary faces are handled correctly by the adaptive
/// call, and GK can be pathologically slow on a trimmed torus, so they stay on
/// the adaptive path.
fn needs_gauss_kronrod(shape: &TopoDS_Shape) -> bool {
    let mut faces = ffi::top_exp::TopExp_Explorer_new(shape, TopAbs_ShapeEnum::TopAbs_FACE);
    while faces.More() {
        let face = ffi::topo_ds::TopoDS::Face(faces.Current());
        match crate::surface_frame::of(face) {
            Some(frame) => {
                if let SurfaceData::Torus {
                    major_radius,
                    minor_radius,
                    ..
                } = frame.into_surface_data()
                    && minor_radius > major_radius
                {
                    return true;
                }
            }
            // The elementary-frame reader does not know this surface: it is a
            // B-spline, a ruled surface, or another form the adaptive call is
            // known to under-integrate.
            None => return true,
        }
        faces.pin_mut().Next();
    }
    false
}

/// A rigid placement, as three rows of `[R | t]`: `world = R * local + t`.
type Frame = [[f64; 4]; 3];

/// `shape` with its top-level location taken off, and the placement that was
/// removed.
///
/// The geometry itself is untouched: a translation (or rotation) location only
/// says where the shape sits, so dropping it leaves the body where it was built.
/// Both halves are `None` when the location is not a rigid motion (a scale or a
/// mirror cannot be taken off this way).
fn strip_location(shape: &TopoDS_Shape) -> (Option<UniquePtr<TopoDS_Shape>>, Option<Frame>) {
    let location = shape.Location();
    if location.IsIdentity() {
        return (None, None);
    }
    let transform = ffi::top_loc::TopLoc_Location_Transformation(&location);
    let Some(trsf) = transform.as_ref() else {
        return (None, None);
    };
    let mut frame = [[0.0; 4]; 3];
    for (row, values) in frame.iter_mut().enumerate() {
        for (column, value) in values.iter_mut().enumerate() {
            *value = trsf.Value(row as i32 + 1, column as i32 + 1);
        }
    }
    // Only a rotation with a translation can be taken off.
    for row in 0..3 {
        for column in 0..3 {
            let dot: f64 = (0..3).map(|k| frame[row][k] * frame[column][k]).sum();
            let wanted = if row == column { 1.0 } else { 0.0 };
            if (dot - wanted).abs() > 1e-9 {
                return (None, None);
            }
        }
    }
    // The inverse is `[R^T | -R^T t]`.
    let transposed = [
        [frame[0][0], frame[1][0], frame[2][0]],
        [frame[0][1], frame[1][1], frame[2][1]],
        [frame[0][2], frame[1][2], frame[2][2]],
    ];
    let translation = [frame[0][3], frame[1][3], frame[2][3]];
    let offset: [f64; 3] =
        std::array::from_fn(|row| (0..3).map(|k| -transposed[row][k] * translation[k]).sum());
    let mut inverse = ffi::gp::new_transform();
    let set = ffi::gp::gp_Trsf_SetValues(
        inverse.pin_mut(),
        transposed[0][0],
        transposed[0][1],
        transposed[0][2],
        offset[0],
        transposed[1][0],
        transposed[1][1],
        transposed[1][2],
        offset[1],
        transposed[2][0],
        transposed[2][1],
        transposed[2][2],
        offset[2],
    );
    if set.is_err() {
        return (None, None);
    }
    let mut op = ffi::b_rep_builder_api::BRepBuilderAPI_Transform_new(shape, &inverse, false);
    if !op.IsDone() {
        return (None, None);
    }
    (Some(owned(op.pin_mut().Shape())), Some(frame))
}

/// `world = R * local + t` for a placement read by [`strip_location`].
fn apply_frame(frame: &Frame, local: Vector3) -> Vector3 {
    Vector3::new(
        frame[0][0] * local.x + frame[0][1] * local.y + frame[0][2] * local.z + frame[0][3],
        frame[1][0] * local.x + frame[1][1] * local.y + frame[1][2] * local.z + frame[1][3],
        frame[2][0] * local.x + frame[2][1] * local.y + frame[2][2] * local.z + frame[2][3],
    )
}

/// The shape moved so its bounding-box centre sits at the origin, and that centre.
///
/// Mass-property integration is translation invariant for volume, area and the
/// inertia about the centre, but it is numerically much better conditioned near
/// the origin. Callers add the returned offset back to a centre of mass.
fn localize(shape: &TopoDS_Shape) -> (UniquePtr<TopoDS_Shape>, Vector3) {
    let mut bnd = ffi::bnd::Bnd_Box_new();
    ffi::b_rep_bnd_lib::BRepBndLib::Add(shape, bnd.pin_mut(), false);
    if bnd.IsVoid() {
        // A shape with no 3D extent (an empty compound, say) has no centre to
        // remove; `Bnd_Box::Get` raises on a void box.
        return (ffi::topo_ds::TopoDS_Shape_to_owned(shape), Vector3::zero());
    }
    bnd.pin_mut().SetGap(0.0);
    let (mut xmin, mut ymin, mut zmin) = (0.0, 0.0, 0.0);
    let (mut xmax, mut ymax, mut zmax) = (0.0, 0.0, 0.0);
    bnd.Get(
        &mut xmin, &mut ymin, &mut zmin, &mut xmax, &mut ymax, &mut zmax,
    );
    let centre = Vector3::new(
        (xmin + xmax) * 0.5,
        (ymin + ymax) * 0.5,
        (zmin + zmax) * 0.5,
    );
    if !centre.x.is_finite() || !centre.y.is_finite() || !centre.z.is_finite() {
        return (ffi::topo_ds::TopoDS_Shape_to_owned(shape), Vector3::zero());
    }
    let mut trsf = ffi::gp::new_transform();
    let from = ffi::gp::new_point(centre.x, centre.y, centre.z);
    let to = ffi::gp::new_point(0.0, 0.0, 0.0);
    trsf.pin_mut().SetTranslation(&from, &to);
    // Attach a location (`copy = false`) instead of baking a copy: the geometry
    // stays where it is, under a translation to the origin. That is cheap, and it
    // is also what makes the integration well conditioned — a *baked* copy of a
    // 0.3 mm half-torus from x = 100000 still took 217 s in Gauss-Kronrod while
    // the same shape under a location took 0.5 ms.
    let mut op = ffi::b_rep_builder_api::BRepBuilderAPI_Transform_new(shape, &trsf, false);
    let moved = if op.IsDone() {
        ffi::topo_ds::TopoDS_Shape_to_owned(op.pin_mut().Shape())
    } else {
        ffi::topo_ds::TopoDS_Shape_to_owned(shape)
    };
    (moved, centre)
}


/// A copy of every shape in a bridged `TopTools_ListOfShape`.
fn list_shapes(list: &TopTools_ListOfShape) -> Vec<Shape> {
    ffi::topo_ds::shape_list_to_vector(list)
        .iter()
        .map(erase)
        .collect()
}

/// A copy of an OCCT shape handle (reference-counted).
fn owned(shape: &TopoDS_Shape) -> UniquePtr<TopoDS_Shape> {
    ffi::topo_ds::TopoDS_Shape_to_owned(shape)
}

/// Borrow every non-null handle in `shapes`.
fn refs(shapes: &[UniquePtr<TopoDS_Shape>]) -> Vec<&TopoDS_Shape> {
    shapes.iter().filter_map(|shape| shape.as_ref()).collect()
}

/// The *direct* children of a shape, in `TopoDS_Iterator` order.
///
/// Unlike `TopExp::MapShapes`, this does not recurse: it is the iteration
/// upstream's `RecursiveAddTools`/`RecursiveCutCompound` perform.
fn direct_children(shape: &TopoDS_Shape) -> Vec<UniquePtr<TopoDS_Shape>> {
    history::children(shape)
}

/// Flatten a shape's compound children recursively, as `RecursiveAddTools` does.
fn flatten_compound(shape: &TopoDS_Shape) -> Vec<UniquePtr<TopoDS_Shape>> {
    let mut out = Vec::new();
    flatten_compound_into(shape, &mut out);
    out
}

fn flatten_compound_into(shape: &TopoDS_Shape, out: &mut Vec<UniquePtr<TopoDS_Shape>>) {
    if shape.ShapeType() == TopAbs_ShapeEnum::TopAbs_COMPOUND {
        for child in direct_children(shape) {
            if let Some(child) = child.as_ref() {
                flatten_compound_into(child, out);
            }
        }
    } else {
        out.push(owned(shape));
    }
}

/// An OCCT shape list holding the given handles, in order.
fn shape_list(shapes: &[&TopoDS_Shape]) -> UniquePtr<TopTools_ListOfShape> {
    let mut list = ffi::top_tools::new_list_of_shape();
    for shape in shapes {
        let _ = list.pin_mut().Append(shape);
    }
    list
}

/// A compound of the given shapes, in order.
fn compound_of(shapes: &[&TopoDS_Shape]) -> UniquePtr<TopoDS_Shape> {
    let mut compound = ffi::topo_ds::TopoDS_Compound_new();
    let builder = ffi::b_rep::BRep_Builder_new();
    let builder = ffi::b_rep::BRep_Builder_upcast_to_topods_builder(&builder);
    builder.MakeCompound(compound.pin_mut());
    let mut compound = ffi::topo_ds::TopoDS_Compound_as_shape(compound);
    for shape in shapes {
        builder.Add(compound.pin_mut(), shape);
    }
    compound
}

/// Upstream's `FCBRepAlgoAPI_BooleanOperation::Build`, for a cut.
///
/// - **Compound tool**, one argument (`RecursiveCutFusedTools`): flatten the
///   tool's compound children. With two or more pieces, fuse them on this same
///   operation object and use the fused result (flattened again when it is a
///   compound) as the tool list. A single-child compound is cut as-is.
/// - **Compound base**, one argument (`RecursiveCutCompound`): cut each direct
///   child with the unchanged tool and assemble the per-child results into a new
///   compound. The operation object keeps the history of the last child build,
///   exactly as upstream's does.
/// - Otherwise the plain two-list boolean is built.
///
/// Returns `None` when OCCT reports the build not done.
fn build_cut_policy(
    op: &mut UniquePtr<ffi::b_rep_algo_api::BRepAlgoAPI_Cut>,
    arguments: &[&TopoDS_Shape],
    tools: &[&TopoDS_Shape],
    operation: CutOperation,
) -> Result<Option<UniquePtr<TopoDS_Shape>>, OcctError> {
    // A null operand would fault in `ShapeType()` below; OCCT's documented
    // `Standard_NullObject` is not implemented, so refuse it here.
    if arguments.iter().any(|shape| shape.IsNull()) || tools.iter().any(|shape| shape.IsNull()) {
        return Ok(None);
    }
    if operation == CutOperation::Cut
        && arguments.len() == 1
        && tools.len() == 1
        && tools[0].ShapeType() == TopAbs_ShapeEnum::TopAbs_COMPOUND
    {
        let mut pieces = flatten_compound(tools[0]);
        if pieces.len() >= 2 {
            // Fuse the tool pieces before cutting. Upstream flips
            // `myOperation` on the cut object and calls `Build()` again.
            let first = pieces.remove(0);
            let rest = refs(&pieces);
            let fuse_arguments = [first.as_ref().expect("a tool piece")];
            let argument_list = shape_list(&fuse_arguments);
            let tool_list = shape_list(&rest);
            history::set_operation(op.pin_mut(), true);
            history::configure_cut(op.pin_mut(), &argument_list, &tool_list);
            history::build_cut(op.pin_mut())
                .map_err(|e| occt_exception(operation.label(), e))?;
            history::set_operation(op.pin_mut(), false);
            if !op.IsDone() {
                return Ok(None);
            }
            let fused = owned(op.pin_mut().Shape());
            // `RecursiveAddTools(myShape)`: a fused result that is still a
            // compound did not all touch, so cut with its pieces individually.
            pieces = flatten_compound(fused.as_ref().expect("the fused tool"));
        }

        let tool_refs = refs(&pieces);
        let argument_list = shape_list(arguments);
        let tool_list = shape_list(&tool_refs);
        history::set_operation(op.pin_mut(), false);
        history::configure_cut(op.pin_mut(), &argument_list, &tool_list);
        history::build_cut(op.pin_mut())
            .map_err(|e| occt_exception(operation.label(), e))?;
        return Ok(boolean_result(op));
    }

    if operation == CutOperation::Cut
        && arguments.len() == 1
        && arguments[0].ShapeType() == TopAbs_ShapeEnum::TopAbs_COMPOUND
    {
        let mut results = Vec::new();
        for child in direct_children(arguments[0]) {
            let child = child.as_ref().expect("a compound child");
            let child_arguments = [child];
            let Some(out) = build_cut_policy(
                op,
                &child_arguments,
                tools,
                CutOperation::Cut,
            )?
            else {
                return Ok(None);
            };
            results.push(out);
        }
        let result_refs = refs(&results);
        return Ok(Some(compound_of(&result_refs)));
    }

    let argument_list = shape_list(arguments);
    let tool_list = shape_list(tools);
    history::set_boolean_operation(op.pin_mut(), operation.code());
    history::configure_cut(op.pin_mut(), &argument_list, &tool_list);
    history::build_cut(op.pin_mut()).map_err(|e| occt_exception(operation.label(), e))?;
    Ok(boolean_result(op))
}

/// `Some` only when OCCT reports done and returns a non-null shape.
fn boolean_result(
    op: &mut UniquePtr<ffi::b_rep_algo_api::BRepAlgoAPI_Cut>,
) -> Option<UniquePtr<TopoDS_Shape>> {
    if !op.IsDone() || op.pin_mut().Shape().IsNull() {
        return None;
    }
    Some(owned(op.pin_mut().Shape()))
}

/// One boolean over two shapes, with upstream's fuzzy contract.
///
/// Every boolean is built on `BRepAlgoAPI_Cut`, which is the class the bridge exposes
/// the operation code and the fuzzy value on — the same thing upstream does through
/// `BRepAlgoAPI_BooleanOperation` and its `myOperation` field. `Cut` goes through
/// [`build_cut_policy`] because upstream's `Build` rewrites a compound tool before
/// OCCT sees it; `Fuse` and `Common` are one plain build.
///
/// The fuzzy value follows `TopoShape::makeElementBoolean`: a positive `tolerance` is
/// used as given, a negative one asks for the automatic value, and `0` leaves the
/// kernel's own confusion tolerance alone. Upstream's *document* features auto-fuzz
/// because they are built through the two-shape `FCBRepAlgoAPI_*` constructors, which
/// is why `containers.rs` passes [`ferrocad_geom::AUTO_FUZZY`] and `Shape.fuse` and
/// friends pass the caller's tolerance through.
fn boolean(
    a: &Shape,
    b: &Shape,
    operation: CutOperation,
    tolerance: f64,
) -> Result<OpResult, GeomError> {
    let a_occt = downcast(a)?;
    let b_occt = downcast(b)?;
    let a_guard = a_occt.borrow();
    let b_guard = b_occt.borrow();
    let sa = a_guard
        .as_ref()
        .ok_or(OcctError::InvalidInput { what: "null shape" })?;
    let sb = b_guard
        .as_ref()
        .ok_or(OcctError::InvalidInput { what: "null shape" })?;
    if sa.IsNull() || sb.IsNull() {
        return Err(OcctError::InvalidInput {
            what: "boolean on a null shape",
        }
        .into());
    }

    let mut op = ffi::b_rep_algo_api::BRepAlgoAPI_Cut_new_default();

    // Build the operands in a frame centred on them, and move the result back.
    // The kernel classifies a face against the other solid with an absolute
    // tolerance: a 0.4 mm socket at x = 100000 (features 0.00002 mm across) has its
    // ball classified as wholly inside the cavity's wall instead of as the sliver
    // between them, and the same shapes at the origin classify correctly.
    let shift = boolean_shift(sa, sb);
    let (local_a, local_b) = match shift {
        Some(centre) => (
            Some(translate_owned(sa, centre.scale(-1.0))),
            Some(translate_owned(sb, centre.scale(-1.0))),
        ),
        None => (None, None),
    };
    let sa_build = local_a.as_deref().unwrap_or(sa);
    let sb_build = local_b.as_deref().unwrap_or(sb);

    // The settings are taken from the operands the kernel sees: the fuzzy value is
    // not recomputed for the internal fuse/cut builds a compound cut performs. A
    // translation does not change the automatic value (it is a diagonal).
    let initial_arguments = shape_list(&[sa_build]);
    let initial_tools = shape_list(&[sb_build]);
    history::configure_cut(op.pin_mut(), &initial_arguments, &initial_tools);
    policy::cut_prepare(op.pin_mut());
    policy::apply_boolean_fuzzy(op.pin_mut(), tolerance);

    let result = match operation {
        CutOperation::Cut => {
            build_cut_policy(&mut op, &[sa_build], &[sb_build], CutOperation::Cut)?
        }
        _ => {
            history::set_boolean_operation(op.pin_mut(), operation.code());
            history::build_cut(op.pin_mut())
                .map_err(|e| occt_exception(operation.label(), e))?;
            boolean_result(&mut op)
        }
    };
    let Some(result) = result else {
        return Err(OcctError::NotDone {
            operation: operation.label(),
        }
        .into());
    };

    let result = result.as_ref().expect("the boolean result");
    let out_maps = sub_shape_maps(result);
    let mut history = build_history(
        [(OperandId::A, sa_build), (OperandId::B, sb_build)],
        &out_maps,
        |sub, mods, gens| {
            history::collect(op.pin_mut().Modified(sub), mods);
            history::collect(op.pin_mut().Generated(sub), gens);
            op.pin_mut().IsDeleted(sub)
        },
    );
    let Some(centre) = shift else {
        return Ok(OpResult::new(erase(result), history));
    };
    // Move the result and every handle the history names back together, so a name
    // still points at the same face.
    let moved = translate_owned(result, centre);
    shift_history(&mut history, centre);
    Ok(OpResult::new(erase(&moved), history))
}

/// How far two boolean operands sit from the origin, relative to their own size,
/// above which the boolean is built in a centred frame.
///
/// A body five orders of magnitude further out than it is big is where the
/// kernel's absolute classifier tolerance starts to decide the answer: the common
/// of a ball and a socket 0.00002 mm apart came back as the whole ball at
/// x = 100000, and as the right sliver at the origin. Ordinary work (a part within
/// a few thousand body-lengths of the origin) keeps the kernel's own frame.
const FAR_FROM_ORIGIN: f64 = 1.0e4;

/// The translation that brings both operands to the origin, when they are far
/// enough out for the kernel to misclassify them.
fn boolean_shift(a: &TopoDS_Shape, b: &TopoDS_Shape) -> Option<Vector3> {
    let mut bnd = ffi::bnd::Bnd_Box_new();
    ffi::b_rep_bnd_lib::BRepBndLib::Add(a, bnd.pin_mut(), false);
    ffi::b_rep_bnd_lib::BRepBndLib::Add(b, bnd.pin_mut(), false);
    if bnd.as_ref().is_none_or(|box_| box_.IsVoid()) {
        return None;
    }
    bnd.pin_mut().SetGap(0.0);
    let (mut xmin, mut ymin, mut zmin) = (0.0, 0.0, 0.0);
    let (mut xmax, mut ymax, mut zmax) = (0.0, 0.0, 0.0);
    bnd.Get(
        &mut xmin, &mut ymin, &mut zmin, &mut xmax, &mut ymax, &mut zmax,
    );
    let centre = Vector3::new(
        (xmin + xmax) * 0.5,
        (ymin + ymax) * 0.5,
        (zmin + zmax) * 0.5,
    );
    let diagonal =
        ((xmax - xmin).powi(2) + (ymax - ymin).powi(2) + (zmax - zmin).powi(2)).sqrt();
    if !centre.length().is_finite() || !diagonal.is_finite() || diagonal <= 0.0 {
        return None;
    }
    if centre.length() <= FAR_FROM_ORIGIN * diagonal {
        return None;
    }
    Some(centre)
}

/// A copy of `shape` under a translation `offset`, as a location rather than a baked
/// copy: the geometry is untouched, only where it sits changes.
fn translate_owned(shape: &TopoDS_Shape, offset: Vector3) -> UniquePtr<TopoDS_Shape> {
    if offset.x == 0.0 && offset.y == 0.0 && offset.z == 0.0 {
        return owned(shape);
    }
    let mut trsf = ffi::gp::new_transform();
    let from = ffi::gp::new_point(0.0, 0.0, 0.0);
    let to = ffi::gp::new_point(offset.x, offset.y, offset.z);
    trsf.pin_mut().SetTranslation(&from, &to);
    let mut op = ffi::b_rep_builder_api::BRepBuilderAPI_Transform_new(shape, &trsf, false);
    if op.IsDone() {
        owned(op.pin_mut().Shape())
    } else {
        owned(shape)
    }
}

/// Translate every sub-shape a history names by `offset`.
fn shift_history(history: &mut History, offset: Vector3) {
    fn one(shape: &Shape, offset: Vector3) -> Shape {
        match downcast(shape) {
            Ok(occt) => {
                let guard = occt.borrow();
                match guard.as_ref() {
                    Some(inner) => erase(&translate_owned(inner, offset)),
                    None => shape.clone(),
                }
            }
            Err(_) => shape.clone(),
        }
    }
    for (input, output) in history.generated.iter_mut() {
        input.shape = one(&input.shape, offset);
        output.shape = one(&output.shape, offset);
    }
    for (input, output) in history.modified.iter_mut() {
        input.shape = one(&input.shape, offset);
        output.shape = one(&output.shape, offset);
    }
    for entry in history.deleted.iter_mut() {
        entry.shape = one(&entry.shape, offset);
    }
    for (input, output) in history.identity.iter_mut() {
        input.shape = one(&input.shape, offset);
        output.shape = one(&output.shape, offset);
    }
    for derivation in history.derived.iter_mut() {
        derivation.source.shape = one(&derivation.source.shape, offset);
        derivation.target.shape = one(&derivation.target.shape, offset);
    }
}

/// The sub-shape kinds a boolean reports lineage for, coarsest first.
///
/// The order is fixed so a history is deterministic; it is not the order of the
/// relation lists (those stay grouped by input), only of enumeration.
const HISTORY_KINDS: [(ElementKind, TopAbs_ShapeEnum); 3] = [
    (ElementKind::Face, TopAbs_ShapeEnum::TopAbs_FACE),
    (ElementKind::Edge, TopAbs_ShapeEnum::TopAbs_EDGE),
    (ElementKind::Vertex, TopAbs_ShapeEnum::TopAbs_VERTEX),
];

/// The OCCT shape type behind a `Shape.countElement` spelling.
///
/// Upstream matches a *prefix* of the name (`boost::starts_with`), so `Faces`
/// and `Face6` both count faces. An unknown spelling counts zero.
fn count_kind(kind: &str) -> Option<TopAbs_ShapeEnum> {
    const KINDS: [(&str, TopAbs_ShapeEnum); 8] = [
        ("Vertex", TopAbs_ShapeEnum::TopAbs_VERTEX),
        ("Edge", TopAbs_ShapeEnum::TopAbs_EDGE),
        ("Face", TopAbs_ShapeEnum::TopAbs_FACE),
        ("Wire", TopAbs_ShapeEnum::TopAbs_WIRE),
        ("Shell", TopAbs_ShapeEnum::TopAbs_SHELL),
        ("Solid", TopAbs_ShapeEnum::TopAbs_SOLID),
        ("Compound", TopAbs_ShapeEnum::TopAbs_COMPOUND),
        ("CompSolid", TopAbs_ShapeEnum::TopAbs_COMPSOLID),
    ];
    KINDS
        .iter()
        .find(|(name, _)| kind.starts_with(name))
        .map(|(_, occt)| *occt)
}

/// The result's sub-shape maps, one per kind in [`HISTORY_KINDS`] order.
///
/// Built before the operation object is probed: the result shape borrows the
/// operation immutably, and `Modified`/`Generated` need it mutably, so the two
/// borrows cannot overlap.
fn sub_shape_maps(shape: &TopoDS_Shape) -> [(ElementKind, UniquePtr<Map>); 3] {
    HISTORY_KINDS.map(|(kind, occt)| (kind, sub_shape_map(shape, occt)))
}

/// Build the [`History`] of a boolean from **both** of its operands.
///
/// Every sub-shape of both operands is enumerated, for each of the three kinds the
/// kernel reports (`Face`, `Edge`, `Vertex`); `probe` fills `mods`/`gens` for one of
/// them and reports whether OCCT considers it deleted. An output is kept only if it
/// appears in the result's map of the same kind, so an element that does not survive
/// there is dropped, as before.
///
/// Each kept relation also records the input's [`ElementId`]: which operand it came
/// from, its kind, and its 1-based ordinal in that operand's map. Names stay
/// positional (`Face1`, `Edge3`, `Vertex8`), so one operand's `Face1` and another's
/// are told apart by identity rather than by spelling. An input with no surviving
/// output is reported deleted only when the kernel says so: unchanged elements
/// remain absent from all three lists.
fn build_history<F>(
    operands: [(OperandId, &TopoDS_Shape); 2],
    out_maps: &[(ElementKind, UniquePtr<Map>); 3],
    mut probe: F,
) -> History
where
    F: FnMut(&TopoDS_Shape, &mut UniquePtr<Map>, &mut UniquePtr<Map>) -> bool,
{
    let mut history = History::default();

    for (operand, in_shape) in operands {
        for (kind_index, (kind, occt_kind)) in HISTORY_KINDS.into_iter().enumerate() {
            let in_map = sub_shape_map(in_shape, occt_kind);
            let out_map = &out_maps[kind_index].1;

            for ordinal in 1..=in_map.Extent() {
                let element = in_map.FindKey(ordinal);
                let mut mods = new_map();
                let mut gens = new_map();
                let deleted = probe(element, &mut mods, &mut gens);
                let input_id = ElementId::new(operand, kind.prefix(), ordinal as usize);

                let mut mapped = false;
                for entry in 1..=mods.Extent() {
                    let out = mods.FindKey(entry);
                    let index = out_map.FindIndex(out);
                    if index > 0 {
                        history.push_modified(
                            element_ref(kind, ordinal, element),
                            input_id.clone(),
                            element_ref(kind, index, out),
                        );
                        mapped = true;
                    }
                }
                for entry in 1..=gens.Extent() {
                    let out = gens.FindKey(entry);
                    let index = out_map.FindIndex(out);
                    if index > 0 {
                        history.push_generated(
                            element_ref(kind, ordinal, element),
                            input_id.clone(),
                            element_ref(kind, index, out),
                        );
                        mapped = true;
                    }
                }
                if !mapped && deleted {
                    history.push_deleted(element_ref(kind, ordinal, element), input_id);
                }
            }
        }
    }

    // The identity (`IsSame`) pass: an unchanged input keeps its name in the
    // result. Upstream's `mapSubElement` runs this before the modified/generated
    // names, so `ElementMap::apply` folds it first too.
    add_identity_relations(&mut history, operands, out_maps);

    // The reverse/forward derivation passes. They name result elements from the
    // result's own incidence graph; see `add_derived_names`.
    add_derived_names(&mut history, out_maps);

    // The identity side table is canonical: sorted by operand, kind, ordinal,
    // relation and output, so the order OCCT reported relations in cannot change
    // how a history compares. The relation lists above keep reporting order.
    history.provenance.sort();
    history
}

/// The `(kind, 1-based ordinal)` behind a positional element name.
fn element_key(name: &str) -> Option<(ElementKind, i32)> {
    for kind in [ElementKind::Face, ElementKind::Edge, ElementKind::Vertex] {
        if let Some(rest) = name.strip_prefix(kind.prefix()) {
            if let Ok(ordinal) = rest.parse::<i32>() {
                return Some((kind, ordinal));
            }
        }
    }
    None
}

/// The relations a refine leaves behind (upstream's `makeElementRefine` history).
///
/// The unifier reports no `Modified` map through the bridge, and it *rebuilds* every
/// sub-shape it keeps, so `IsSame` is false even for an element it did not touch.
/// Matching is therefore geometric: an input element whose measure and centre of mass
/// (a vertex: its point) are found once in the result keeps its name through an
/// identity relation, and one the unifier merged into a larger element — or removed —
/// is retired. Naming a merged face after either of its parents would be an invention,
/// which the lineage layer refuses to make.
fn refine_history(before: &TopoDS_Shape, after: &TopoDS_Shape) -> History {
    let mut history = History::default();
    for (kind, occt_kind) in HISTORY_KINDS {
        let in_map = sub_shape_map(before, occt_kind);
        let out_map = sub_shape_map(after, occt_kind);
        let out_keys: Vec<Option<(f64, Vector3)>> = (1..=out_map.Extent())
            .map(|index| sub_shape_key(kind, &out_map.FindKey(index)))
            .collect();
        for ordinal in 1..=in_map.Extent() {
            let element = in_map.FindKey(ordinal);
            let matched = sub_shape_key(kind, &element).and_then(|key| {
                let mut hits = out_keys
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| other.as_ref().is_some_and(|other| same_key(&key, other)))
                    .map(|(index, _)| index as i32 + 1);
                let first = hits.next()?;
                // Two geometrically identical outputs make the match ambiguous, so
                // the name is retired rather than bound to either.
                if hits.next().is_some() {
                    return None;
                }
                Some(first)
            });
            match matched {
                Some(index) => history.push_identity(
                    element_ref(kind, ordinal, &element),
                    element_ref(kind, index, &out_map.FindKey(index)),
                ),
                None => history.push_deleted(
                    element_ref(kind, ordinal, &element),
                    ElementId::new(OperandId::A, kind.prefix(), ordinal as usize),
                ),
            }
        }
    }
    history.provenance.sort();
    history
}

/// A sub-element's geometric identity: its measure (length, area) and its centre of
/// mass. A vertex measures zero and identifies by its point.
fn sub_shape_key(kind: ElementKind, shape: &TopoDS_Shape) -> Option<(f64, Vector3)> {
    if kind == ElementKind::Vertex {
        let point = ffi::b_rep::BRep_Tool_Pnt(ffi::topo_ds::TopoDS::Vertex(shape));
        return Some((0.0, Vector3::new(point.X(), point.Y(), point.Z())));
    }
    crate::shape_ops::measure_key(shape)
}

/// Whether two sub-shape keys name the same geometry.
///
/// The unifier rebuilds without moving anything, so the two sides agree to rounding;
/// the tolerance is OCCT's confusion distance for the centre and a relative one for
/// the measure, which keeps two differently sized faces apart.
fn same_key(a: &(f64, Vector3), b: &(f64, Vector3)) -> bool {
    let scale = a.0.abs().max(b.0.abs()).max(1.0);
    (a.0 - b.0).abs() <= 1e-7 * scale && a.1.sub(&b.1).length() <= 1e-7
}

/// Record every input sub-element that survives unchanged as the same result
/// sub-element (`IsSame`), under the same kind.
///
/// This is upstream's `mapSubElement(shapes)` identity mapping: it names a result
/// element after the input element it literally still is, without claiming the
/// operation modified or generated it.
fn add_identity_relations(
    history: &mut History,
    operands: [(OperandId, &TopoDS_Shape); 2],
    out_maps: &[(ElementKind, UniquePtr<Map>); 3],
) {
    for (_operand, in_shape) in operands {
        for (kind_index, (kind, occt_kind)) in HISTORY_KINDS.into_iter().enumerate() {
            let in_map = sub_shape_map(in_shape, occt_kind);
            let out_map = &out_maps[kind_index].1;
            for ordinal in 1..=in_map.Extent() {
                let element = in_map.FindKey(ordinal);
                let index = out_map.FindIndex(element);
                if index > 0 {
                    history.push_identity(
                        element_ref(kind, ordinal, element),
                        element_ref(kind, index, out_map.FindKey(index)),
                    );
                }
            }
        }
    }
}

/// Name result elements from the result's incidence graph, mirroring upstream's
/// derivation passes.
///
/// 1. **Reverse** (faces, then edges): a *named* upper element names the lower
///    elements it contains that are still unnamed (`Face1` names its edges, an
///    edge names its vertices).
/// 2. **Forward** (edges, then faces): a still-unnamed higher element is named
///    from its lower elements, but only when **all** of them are named. An edge
///    uses its vertices; a face uses the edges of its outer wire, as upstream
///    does.
///
/// A derivation is recorded as a naming relation, not as operand provenance.
fn add_derived_names(history: &mut History, out_maps: &[(ElementKind, UniquePtr<Map>); 3]) {
    let face_map = &out_maps[0].1;
    let edge_map = &out_maps[1].1;
    let vertex_map = &out_maps[2].1;

    let mut named: BTreeSet<(ElementKind, i32)> = BTreeSet::new();
    for (_, output) in history.modified.iter().chain(&history.generated) {
        if let Some(key) = element_key(&output.name) {
            named.insert(key);
        }
    }
    for (_, output) in &history.identity {
        if let Some(key) = element_key(&output.name) {
            named.insert(key);
        }
    }

    // Reverse pass: face -> edge, then edge -> vertex.
    for (upper_kind, upper_map, lower_kind, lower_occt) in [
        (
            ElementKind::Face,
            face_map,
            ElementKind::Edge,
            TopAbs_ShapeEnum::TopAbs_EDGE,
        ),
        (
            ElementKind::Edge,
            edge_map,
            ElementKind::Vertex,
            TopAbs_ShapeEnum::TopAbs_VERTEX,
        ),
    ] {
        let lower_map = if lower_kind == ElementKind::Edge {
            edge_map
        } else {
            vertex_map
        };
        for index in 1..=upper_map.Extent() {
            if !named.contains(&(upper_kind, index)) {
                continue;
            }
            let upper = upper_map.FindKey(index);
            let sub = sub_shape_map(upper, lower_occt);
            for sub_index in 1..=sub.Extent() {
                let lower_shape = sub.FindKey(sub_index);
                let lower_index = lower_map.FindIndex(lower_shape);
                if lower_index <= 0 || named.contains(&(lower_kind, lower_index)) {
                    continue;
                }
                history.push_derived(
                    element_ref(upper_kind, index, upper),
                    element_ref(lower_kind, lower_index, lower_map.FindKey(lower_index)),
                );
                named.insert((lower_kind, lower_index));
            }
        }
    }

    // Forward pass: edges from their vertices.
    for index in 1..=edge_map.Extent() {
        if named.contains(&(ElementKind::Edge, index)) {
            continue;
        }
        let edge = edge_map.FindKey(index);
        let Some(lower) =
            complete_lower(&edge, TopAbs_ShapeEnum::TopAbs_VERTEX, vertex_map, &named)
        else {
            continue;
        };
        for ordinal in lower {
            history.push_derived(
                element_ref(ElementKind::Vertex, ordinal, vertex_map.FindKey(ordinal)),
                element_ref(ElementKind::Edge, index, edge),
            );
        }
        named.insert((ElementKind::Edge, index));
    }

    // Forward pass: faces from the edges of their outer wire.
    for index in 1..=face_map.Extent() {
        if named.contains(&(ElementKind::Face, index)) {
            continue;
        }
        let face = face_map.FindKey(index);
        let wire = ffi::b_rep_tools::outer_wire(ffi::topo_ds::TopoDS::Face(face));
        let Some(wire) = wire.as_ref() else {
            continue;
        };
        let wire = ffi::topo_ds::cast_wire_to_shape(wire);
        let Some(lower) = complete_lower(wire, TopAbs_ShapeEnum::TopAbs_EDGE, edge_map, &named)
        else {
            continue;
        };
        for ordinal in lower {
            history.push_derived(
                element_ref(ElementKind::Edge, ordinal, edge_map.FindKey(ordinal)),
                element_ref(ElementKind::Face, index, face),
            );
        }
        named.insert((ElementKind::Face, index));
    }
}

/// The distinct lower-element ordinals of `shape`, or `None` unless there is at
/// least one and every one is already `named`.
fn complete_lower(
    shape: &TopoDS_Shape,
    kind: TopAbs_ShapeEnum,
    map: &UniquePtr<Map>,
    named: &BTreeSet<(ElementKind, i32)>,
) -> Option<Vec<i32>> {
    let element_kind = if kind == TopAbs_ShapeEnum::TopAbs_EDGE {
        ElementKind::Edge
    } else {
        ElementKind::Vertex
    };
    let sub = sub_shape_map(shape, kind);
    let mut ordinals: Vec<i32> = Vec::new();
    for index in 1..=sub.Extent() {
        let index = map.FindIndex(sub.FindKey(index));
        if index <= 0 || !named.contains(&(element_kind, index)) {
            return None;
        }
        if !ordinals.contains(&index) {
            ordinals.push(index);
        }
    }
    (!ordinals.is_empty()).then_some(ordinals)
}

/// A positional element reference into an operand (`FaceN`, `EdgeN`, `VertexN`).
fn element_ref(kind: ElementKind, index: i32, shape: &TopoDS_Shape) -> ElementRef {
    ElementRef {
        shape: erase(shape),
        name: format!("{}{index}", kind.prefix()),
    }
}

/// The top-level parts of a compound: its solids when it has any, else its
/// faces, then edges, then wires (the split pieces General Fuse returns).
fn top_level_parts(shape: &TopoDS_Shape) -> Vec<Shape> {
    for kind in [
        TopAbs_ShapeEnum::TopAbs_SOLID,
        TopAbs_ShapeEnum::TopAbs_SHELL,
        TopAbs_ShapeEnum::TopAbs_FACE,
        TopAbs_ShapeEnum::TopAbs_EDGE,
        TopAbs_ShapeEnum::TopAbs_WIRE,
        TopAbs_ShapeEnum::TopAbs_VERTEX,
    ] {
        let map = sub_shape_map(shape, kind);
        if map.Extent() > 0 {
            return (1..=map.Extent())
                .map(|index| erase(map.FindKey(index)))
                .collect();
        }
    }
    Vec::new()
}

/// The shapes in an OCCT shape list, in the list's order.
fn collect_list(list: &UniquePtr<TopTools_ListOfShape>) -> Vec<Shape> {
    let Some(list) = list.as_ref() else {
        return Vec::new();
    };
    ffi::topo_ds::shape_list_to_vector(list)
        .iter()
        .map(erase)
        .collect()
}

/// A `gp_Trsf` equivalent to a FerroCAD [`Placement`] (rotation about the origin,
/// then translation).
fn transform_from(placement: &Placement) -> UniquePtr<ffi::gp::gp_Trsf> {
    let mut trsf = ffi::gp::new_transform();
    let angle = placement.rotation.angle();
    if angle.abs() > 1e-12 {
        let axis = placement.rotation.axis();
        let dir = ffi::gp::gp_Dir_new(axis.x, axis.y, axis.z);
        let origin = ffi::gp::new_point(0.0, 0.0, 0.0);
        let ax1 = ffi::gp::gp_Ax1_new(&origin, &dir);
        trsf.pin_mut().SetRotation(&ax1, angle);
    }
    let translation = ffi::gp::new_vec(placement.base.x, placement.base.y, placement.base.z);
    trsf.pin_mut().set_translation_vec(&translation);
    trsf
}

/// Parse a positional sub-element name (`Face6`, `Edge12`).
fn parse_sub_name(name: &str) -> Option<(TopAbs_ShapeEnum, i32)> {
    for (prefix, kind) in [
        ("Solid", TopAbs_ShapeEnum::TopAbs_SOLID),
        ("Shell", TopAbs_ShapeEnum::TopAbs_SHELL),
        ("Face", TopAbs_ShapeEnum::TopAbs_FACE),
        ("Wire", TopAbs_ShapeEnum::TopAbs_WIRE),
        ("Edge", TopAbs_ShapeEnum::TopAbs_EDGE),
        ("Vertex", TopAbs_ShapeEnum::TopAbs_VERTEX),
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if let Ok(index) = rest.parse::<i32>() {
                return Some((kind, index));
            }
        }
    }
    None
}

/// A `gp_Pnt` from a [`Vector3`].
fn axis_from(base: Vector3, direction: Vector3) -> Result<UniquePtr<ffi::gp::gp_Ax2>, GeomError> {
    if !direction.x.is_finite()
        || !direction.y.is_finite()
        || !direction.z.is_finite()
        || (direction.x == 0.0 && direction.y == 0.0 && direction.z == 0.0)
    {
        return Err(OcctError::InvalidInput {
            what: "a primitive needs a finite, non-zero direction",
        }
        .into());
    }
    let origin = point(base);
    let direction = ffi::gp::gp_Dir_new(direction.x, direction.y, direction.z);
    Ok(ffi::gp::gp_Ax2_new(&origin, &direction))
}

/// Refuse a dimension an OCCT primitive constructor raises on.
///
/// Refuse a dimension the kernel would reject. `ferrocad_occt_cxx` 0.5's
/// checked `BRepPrimAPI_Make*_new` would also return `Err` for these, but that
/// is a kernel exception; this pre-check keeps the failure a domain error the
/// UI can steer from (F6).
fn positive(value: f64, what: &'static str) -> Result<(), GeomError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(OcctError::InvalidInput { what }.into());
    }
    Ok(())
}

fn point(vector: Vector3) -> UniquePtr<ffi::gp::gp_Pnt> {
    ffi::gp::new_point(vector.x, vector.y, vector.z)
}

/// A flat xyz list, the form the `ferrocad_part_cxx` B-spline helpers take.
fn flatten(points: &[Vector3]) -> Vec<f64> {
    let mut coords = Vec::with_capacity(points.len() * 3);
    for point in points {
        coords.extend_from_slice(&[point.x, point.y, point.z]);
    }
    coords
}

/// The frame of an elliptical conic, in the form `fc_conic_edge` takes.
trait ConicFrame {
    fn conic_frame(&self) -> (Vector3, Vector3, Vector3, f64, f64);
}

impl ConicFrame for Ellipse {
    fn conic_frame(&self) -> (Vector3, Vector3, Vector3, f64, f64) {
        (
            self.center(),
            self.normal(),
            self.x_axis(),
            self.major_radius(),
            self.minor_radius(),
        )
    }
}

impl ConicFrame for Hyperbola {
    fn conic_frame(&self) -> (Vector3, Vector3, Vector3, f64, f64) {
        (
            self.center(),
            self.normal(),
            self.x_axis(),
            self.major_radius(),
            self.minor_radius(),
        )
    }
}

impl ConicFrame for Parabola {
    fn conic_frame(&self) -> (Vector3, Vector3, Vector3, f64, f64) {
        (
            self.vertex(),
            self.normal(),
            self.x_axis(),
            self.focal(),
            0.0,
        )
    }
}

/// A trimmed conic edge (ellipse, hyperbola or parabola) from its frame.
fn edge_from_conic<T: ConicFrame>(
    kind: i32,
    curve: &T,
    first: f64,
    last: f64,
    what: &'static str,
) -> Result<Shape, GeomError> {
    let (center, normal, x_axis, major, minor) = curve.conic_frame();
    let edge = crate::curve::conic_edge(
        kind,
        center,
        normal,
        x_axis,
        major,
        minor,
        first,
        last,
    );
    let Some(edge) = edge else {
        return Err(OcctError::NotDone { operation: what }.into());
    };
    Ok(erase(&edge))
}

/// A Bezier edge (`Geom_BezierCurve`).
///
/// OCCT parameterises a Bezier on `[0, 1]`; a curve stored over another range is
/// re-expressed there (the geometry is unchanged, but the edge's parameters are
/// `[0, 1]`). The Python `toShape` path keeps arbitrary ranges by converting to a
/// B-spline instead.
fn edge_from_bezier(curve: &BezierCurve) -> Result<Shape, GeomError> {
    let edge = crate::curve::bezier_edge(&flatten(curve.poles()), curve.weights());
    let Some(edge) = edge else {
        return Err(OcctError::NotDone {
            operation: "make_edge (Bezier)",
        }
        .into());
    };
    Ok(erase(&edge))
}

/// A B-spline edge, re-segmenting when the stored range is narrower than the knot
/// domain.
fn edge_from_nurbs(curve: &NurbsCurve) -> Result<Shape, GeomError> {
    let edge = crate::curve::bspline_edge_range(
        &flatten(curve.poles()),
        curve.weights(),
        curve.knots(),
        curve.mults(),
        curve.degree(),
        curve.is_periodic(),
        curve.first(),
        curve.last(),
    );
    let Some(edge) = edge else {
        return Err(OcctError::NotDone {
            operation: "make_edge (B-spline)",
        }
        .into());
    };
    Ok(erase(&edge))
}

/// A circular edge from the analytic circle.
///
/// The edge's parameterisation origin is OCCT's choice: `gp_Ax2` is built from a
/// point and a normal only, so the curve comes back with its own `x_axis` after
/// [`curve_of`](GeometryBackend::curve_of). The geometry (centre, normal, radius)
/// is what round-trips; an arc's angles are carried by its three points instead.
/// A full circular edge from the analytic circle.
///
/// The **analytic X axis** goes through to `gp_Ax2`: it is the direction the
/// circle reports as `XAxis`/`AngleXU`, and it is where the edge's parameter 0
/// (and its seam vertex) must sit. Letting `gp_Ax2` choose the X direction from
/// the normal alone made a `-Z` circle build its edge with the seam half a turn
/// from the frame the same circle reported, which split a sew seam into two arcs
/// (`SimpleCAD`'s boss rebuild counted three circles instead of two).
fn edge_from_circle(circle: &Circle) -> Result<Shape, GeomError> {
    let center = point(circle.center());
    let normal = ffi::gp::gp_Dir_new(circle.normal().x, circle.normal().y, circle.normal().z);
    let x_axis = circle.x_axis();
    let x_dir = ffi::gp::gp_Dir_new(x_axis.x, x_axis.y, x_axis.z);
    let axis = match ffi::gp::gp_Ax2_new3(&center, &normal, &x_dir) {
        Ok(axis) => axis,
        Err(_) => {
            return Err(OcctError::NotDone {
                operation: "make_edge (circle)",
            }
            .into())
        }
    };
    let circ = ffi::gp::gp_Circ_new(&axis, circle.radius());
    let mut make = ffi::b_rep_builder_api::BRepBuilderAPI_MakeEdge_circle(&circ);
    if !make.IsDone() {
        return Err(OcctError::NotDone {
            operation: "make_edge (circle)",
        }
        .into());
    }
    Ok(erase(ffi::topo_ds::cast_edge_to_shape(
        make.pin_mut().Edge(),
    )))
}

/// A full elliptical edge from the analytic ellipse.
///
/// The frame goes through explicitly (centre, plane normal, major-axis direction,
/// the two radii) because `gp_Elips`' axis placement carries all of them; the
/// edge parameterisation starts on the major axis.
fn edge_from_ellipse(ellipse: &Ellipse) -> Result<Shape, GeomError> {
    let edge = crate::curve::ellipse_edge(
        ellipse.center(),
        ellipse.normal(),
        ellipse.x_axis(),
        ellipse.major_radius(),
        ellipse.minor_radius(),
    );
    let Some(edge) = edge else {
        return Err(OcctError::NotDone {
            operation: "make_edge (ellipse)",
        }
        .into());
    };
    Ok(erase(&edge))
}

#[cfg(test)]
mod provenance_tests {
    //! Golden histories for the two-input booleans: both operands, all three
    //! element kinds, and the identity behind every reported relation.
    //!
    //! The counts are the OCCT 7.8 answer for two coincident-sized boxes, one offset
    //! by `(5, 5, 5)`. They are exact on purpose: this is the baseline S4 hands to
    //! the lineage layer, so a kernel or adapter change should be visible here first.

    use std::collections::{BTreeMap, BTreeSet};

    use ferrocad_geom::{ElementKind, GeometryBackend, History, OperandId, Relation};
    use ferrocad_types::Rotation;

    use super::*;

    /// Overlapping 10³ boxes: `a` at the origin, `b` shifted by `(5, 5, 5)`.
    fn overlapping_boxes(backend: &OcctBackend) -> (Shape, Shape) {
        let a = backend.make_box(10.0, 10.0, 10.0).unwrap();
        let b = backend
            .place(
                &backend.make_box(10.0, 10.0, 10.0).unwrap(),
                &Placement {
                    base: Vector3::new(5.0, 5.0, 5.0),
                    rotation: Rotation::identity(),
                },
            )
            .unwrap();
        (a, b)
    }

    /// `(operand, kind, relation) -> count` over the provenance side table.
    fn counts(history: &History) -> BTreeMap<(OperandId, String, Relation), usize> {
        let mut counts = BTreeMap::new();
        for entry in &history.provenance {
            *counts
                .entry((
                    entry.input.operand(),
                    entry.input.kind().to_string(),
                    entry.relation,
                ))
                .or_insert(0) += 1;
        }
        counts
    }

    fn expected(
        entries: &[(OperandId, &str, Relation, usize)],
    ) -> BTreeMap<(OperandId, String, Relation), usize> {
        entries
            .iter()
            .map(|(operand, kind, relation, count)| {
                ((*operand, kind.to_string(), *relation), *count)
            })
            .collect()
    }

    /// Split a positional name into its kind prefix and 1-based ordinal.
    fn split_name(name: &str) -> (String, usize) {
        for prefix in ["Face", "Edge", "Vertex"] {
            if let Some(rest) = name.strip_prefix(prefix) {
                let ordinal = rest.parse().expect("a positional ordinal");
                return (prefix.to_string(), ordinal);
            }
        }
        panic!("not a positional sub-element name: {name}");
    }

    /// The relation lists projected onto `(kind, ordinal, relation, output)`.
    ///
    /// The relation lists have no operand field, so this is compared with the
    /// provenance projection to check that every reported relation has exactly one
    /// identity entry; the per-operand counts above then check the operand split.
    fn relation_projection(history: &History) -> Vec<(String, usize, Relation, Option<String>)> {
        let mut entries = Vec::new();
        for (input, output) in &history.modified {
            let (kind, ordinal) = split_name(&input.name);
            entries.push((kind, ordinal, Relation::Modified, Some(output.name.clone())));
        }
        for (input, output) in &history.generated {
            let (kind, ordinal) = split_name(&input.name);
            entries.push((
                kind,
                ordinal,
                Relation::Generated,
                Some(output.name.clone()),
            ));
        }
        for input in &history.deleted {
            let (kind, ordinal) = split_name(&input.name);
            entries.push((kind, ordinal, Relation::Deleted, None));
        }
        entries.sort();
        entries
    }

    fn provenance_projection(history: &History) -> Vec<(String, usize, Relation, Option<String>)> {
        let mut entries: Vec<_> = history
            .provenance
            .iter()
            .map(|entry| {
                (
                    entry.input.kind().to_string(),
                    entry.input.ordinal(),
                    entry.relation,
                    entry.output.clone(),
                )
            })
            .collect();
        entries.sort();
        entries
    }

    /// The ordered names in each relation list, for run-to-run comparison.
    fn relation_names(
        history: &History,
    ) -> (Vec<(String, String)>, Vec<(String, String)>, Vec<String>) {
        (
            history
                .modified
                .iter()
                .map(|(input, output)| (input.name.clone(), output.name.clone()))
                .collect(),
            history
                .generated
                .iter()
                .map(|(input, output)| (input.name.clone(), output.name.clone()))
                .collect(),
            history
                .deleted
                .iter()
                .map(|input| input.name.clone())
                .collect(),
        )
    }

    /// Every identity is in range for its operand and every output resolves in the
    /// result, under the same kind. Names stay positional, so the two must agree.
    fn assert_histories_are_coherent(
        backend: &OcctBackend,
        operands: [(&Shape, OperandId); 2],
        result: &Shape,
        history: &History,
    ) {
        let kinds = [ElementKind::Face, ElementKind::Edge, ElementKind::Vertex];
        let total = |shape: &Shape, kind: ElementKind| backend.elements(shape, kind).len();

        let mut outputs = BTreeMap::new();
        for kind in kinds {
            outputs.insert(kind.prefix(), total(result, kind));
        }

        for entry in &history.provenance {
            let operand = operands
                .iter()
                .find(|(_, id)| *id == entry.input.operand())
                .map(|(shape, _)| *shape)
                .expect("a known operand");
            let kind = kinds
                .iter()
                .find(|kind| kind.prefix() == entry.input.kind())
                .copied()
                .expect("Face, Edge or Vertex");

            let input_total = total(operand, kind);
            assert!(
                (1..=input_total).contains(&entry.input.ordinal()),
                "{} {}#{} is outside the operand's {input_total} elements",
                entry.input.kind(),
                entry.input.operand().position(),
                entry.input.ordinal(),
            );

            if let Some(output) = &entry.output {
                let (output_kind, ordinal) = split_name(output);
                assert_eq!(
                    output_kind,
                    entry.input.kind(),
                    "an input keeps its kind in the result"
                );
                let output_total = outputs[output_kind.as_str()];
                assert!(
                    ordinal >= 1 && ordinal <= output_total,
                    "output {output} is outside the result's {output_total} {output_kind}s",
                );
            }
        }

        assert_eq!(
            provenance_projection(history),
            relation_projection(history),
            "every relation has exactly one identity entry",
        );

        let operand_ids: BTreeSet<_> = history
            .provenance
            .iter()
            .map(|entry| entry.input.operand())
            .collect();
        assert_eq!(
            operand_ids,
            BTreeSet::from([OperandId::A, OperandId::B]),
            "both operands are reported",
        );
    }

    /// A general fuse answers every input from **one** build, so the images it reports
    /// belong to the result it returns.
    ///
    /// Rebuilding the fuse per input (what this replaced) gave each input its own
    /// independent copy: mixing those copies into one face left coincident, unshared
    /// vertices, and SimpleCAD's local face split could not rebuild the faces around a
    /// split line.
    /// A boolean honours upstream's `tol`: `0` is the kernel's own tolerance, a
    /// positive value is the fuzzy value, and `AUTO_FUZZY` is the bounding-box
    /// diagonal times the confusion tolerance.
    ///
    /// A gap wider than the fuzzy value keeps two bodies; a fuzzy value wider than the
    /// gap bridges it into one. This is the contract `Shape.fuse`/`cut`/`common` pass
    /// their `tolerance` argument to, and it is why the document booleans — which
    /// upstream builds through the auto-fuzzing `FCBRepAlgoAPI_*` constructors — ask
    /// for `AUTO_FUZZY` explicitly.
    #[test]
    fn a_boolean_honours_the_fuzzy_tolerance() {
        let backend = OcctBackend::new();
        let a = backend.make_box(10.0, 10.0, 10.0).unwrap();
        let b = backend
            .place(
                &backend.make_box(10.0, 10.0, 10.0).unwrap(),
                &Placement {
                    base: Vector3::new(10.0 + 1e-4, 0.0, 0.0),
                    rotation: Rotation::identity(),
                },
            )
            .unwrap();

        let exact = backend.fuse(&a, &b, 0.0).unwrap();
        assert_eq!(
            backend.elements(&exact.shape, ElementKind::Solid).len(),
            2,
            "a 1e-4 gap is wider than the confusion tolerance"
        );

        let fuzzy = backend.fuse(&a, &b, 1e-2).unwrap();
        assert_eq!(
            backend.elements(&fuzzy.shape, ElementKind::Solid).len(),
            1,
            "a fuzzy value wider than the gap bridges it"
        );

        // The automatic value for these bounds is ~2.5e-6, so it does not bridge it.
        let auto = backend.fuse(&a, &b, ferrocad_geom::AUTO_FUZZY).unwrap();
        assert_eq!(
            backend.elements(&auto.shape, ElementKind::Solid).len(),
            2,
            "the automatic value is measured from the bounds"
        );
    }

    #[test]
    fn a_general_fuse_reports_images_of_its_own_result() {
        let backend = OcctBackend::new();
        let a = backend.make_box(10.0, 10.0, 10.0).unwrap();
        let b = backend
            .place(
                &backend.make_box(10.0, 10.0, 10.0).unwrap(),
                &Placement {
                    base: Vector3::new(5.0, 0.0, 0.0),
                    rotation: Rotation::identity(),
                },
            )
            .unwrap();
        // An edge as an argument of its own: the fuse cuts it where the other box
        // crosses it, and reports the pieces.
        let edge = backend.elements(&a, ElementKind::Edge)[0].shape.clone();

        let (result, split) = backend
            .general_fuse(&[a.clone(), b, edge], 0.0)
            .unwrap();
        assert_eq!(split.len(), 3, "one group per input");

        // Every reported piece must be a sub-shape of the returned result, and at
        // least one input must report something: the overlap splits a face of the
        // first box.
        let mut reported = 0;
        for pieces in &split {
            for piece in pieces {
                reported += 1;
                let kind = backend.shape_type(piece).expect("a kind");
                let element_kind = ElementKind::ALL
                    .into_iter()
                    .find(|candidate| candidate.prefix() == kind)
                    .expect("a known element kind");
                let same_kind = backend.elements(&result, element_kind);
                assert!(
                    same_kind
                        .iter()
                        .any(|element| backend.same_shape(&element.shape, piece)),
                    "a reported {kind} belongs to the returned result"
                );
            }
        }
        assert!(reported > 0, "the overlap splits an input");
    }

    /// The intrinsic map of a container: every element named once, nothing else.
    ///
    /// These are upstream's `ElementMapSize` counts for the same shapes: two boxes
    /// combine to 52 names, a general-fused pair to 60, and a circle swept along a
    /// line to 6. A primitive and a compound of lower elements keep no intrinsic
    /// map; an operation result uses its own history.
    #[test]
    fn a_container_names_its_own_elements() {
        use ferrocad_geom::{Lineage, MapVersion};
        let backend = OcctBackend::new();
        let a = backend.make_box(1.0, 2.0, 2.0).unwrap();
        let b = backend.make_box(2.0, 1.0, 2.0).unwrap();

        // A primitive has no intrinsic map; an operation result gets its names from
        // the operation (even when OCCT hands it back as a compound).
        assert!(backend.intrinsic_history(&a).is_none());
        let fused = backend.fuse(&a, &b, 0.0).unwrap();
        let lineage = Lineage::from_history(&fused.history, MapVersion::default());
        assert_eq!(lineage.reverse().len(), 58, "the boolean's own history");

        // A compound of two boxes: 2 × (6 faces + 12 edges + 8 vertices).
        let compound = backend.make_compound(&[a.clone(), b.clone()]).unwrap();
        let history = backend
            .intrinsic_history(&compound)
            .expect("a compound of bodies names itself");
        assert_eq!(history.identity.len(), 52);
        assert!(history.modified.is_empty());
        assert!(history.generated.is_empty());
        assert!(history.deleted.is_empty());
        let lineage = Lineage::from_history(&history, MapVersion::default());
        assert_eq!(lineage.reverse().len(), 52);

        // A compound of lower elements is an internal container, not a body.
        let faces: Vec<Shape> = backend
            .elements(&a, ElementKind::Face)
            .into_iter()
            .map(|element| element.shape)
            .collect();
        let lower = backend.make_compound(&faces).unwrap();
        assert!(backend.intrinsic_history(&lower).is_none());

        // General fuse: the result compound names all 60 elements.
        let (result, _split) = backend
            .general_fuse(&[a.clone(), b.clone()], 0.0)
            .unwrap();
        let history = backend
            .intrinsic_history(&result)
            .expect("the result names itself");
        assert_eq!(history.identity.len(), 60);

        // A sweep names its six elements (one face, three edges, two vertices).
        use ferrocad_curves::{Circle, LineSegment};
        let profile = backend
            .make_edge(&ferrocad_curves::EdgeCurve::Circle(
                Circle::new(Vector3::zero(), Vector3::new(0.0, 0.0, 1.0), 5.0).unwrap(),
            ))
            .unwrap();
        let spine = backend
            .make_edge(&ferrocad_curves::EdgeCurve::LineSegment(
                LineSegment::new(Vector3::zero(), Vector3::new(0.0, 0.0, 10.0)).unwrap(),
            ))
            .unwrap();
        let sweep = backend.make_pipe(&spine, &profile, 0.001).unwrap();
        assert_eq!(backend.name_every_element(&sweep).identity.len(), 6);
    }

    #[test]
    fn a_refine_keeps_every_name_it_does_not_merge() {
        let backend = OcctBackend::new();
        let (a, b) = overlapping_boxes(&backend);
        let fused = backend.fuse(&a, &b, 0.0).unwrap();

        let refined = backend.refine(&fused.shape).expect("the backend refines");
        assert!(
            !refined.shape.is_same(&fused.shape),
            "the unifier rebuilds the shape even when it merges nothing"
        );
        assert!(
            refined.history.modified.is_empty() && refined.history.generated.is_empty(),
            "a refine is nothing but identity and deletion"
        );
        assert!(
            refined.history.deleted.is_empty(),
            "no two faces of this fuse are coplanar, so nothing is merged"
        );
        assert_eq!(
            refined.history.identity.len(),
            ["Face", "Edge", "Vertex"]
                .into_iter()
                .map(|kind| backend.count_sub_shapes(&fused.shape, kind).unwrap())
                .sum::<usize>(),
            "every face, edge and vertex keeps its name"
        );
        assert!(
            !refined.history.identity.is_empty(),
            "matching is geometric, so a rebuilt face still keeps its name"
        );
    }

    #[test]
    fn fuse_reports_both_operands_and_all_three_kinds() {
        let backend = OcctBackend::new();
        let (a, b) = overlapping_boxes(&backend);
        let out = backend.fuse(&a, &b, 0.0).unwrap();

        assert_eq!(
            counts(&out.history),
            expected(&[
                (OperandId::A, "Face", Relation::Modified, 3),
                (OperandId::A, "Edge", Relation::Modified, 3),
                (OperandId::A, "Vertex", Relation::Deleted, 1),
                (OperandId::B, "Face", Relation::Modified, 3),
                (OperandId::B, "Edge", Relation::Modified, 3),
                (OperandId::B, "Vertex", Relation::Deleted, 1),
            ]),
        );
        assert!(
            out.history.generated.is_empty(),
            "fuse generates no new elements"
        );

        assert_histories_are_coherent(
            &backend,
            [(&a, OperandId::A), (&b, OperandId::B)],
            &out.shape,
            &out.history,
        );

        // Identity is canonical: the side table is sorted even though the relation
        // lists stay in reporting order.
        let mut sorted = out.history.provenance.clone();
        sorted.sort();
        assert_eq!(sorted, out.history.provenance);
    }

    #[test]
    fn cut_reports_both_operands_and_all_three_kinds() {
        let backend = OcctBackend::new();
        let (a, b) = overlapping_boxes(&backend);
        let out = backend.cut(&a, &b, 0.0).unwrap();

        assert_eq!(
            counts(&out.history),
            expected(&[
                (OperandId::A, "Face", Relation::Modified, 3),
                (OperandId::A, "Edge", Relation::Modified, 3),
                (OperandId::A, "Vertex", Relation::Deleted, 1),
                // The tool contributes the new walls; the rest of it is consumed.
                (OperandId::B, "Face", Relation::Modified, 3),
                (OperandId::B, "Face", Relation::Deleted, 3),
                (OperandId::B, "Edge", Relation::Modified, 3),
                (OperandId::B, "Edge", Relation::Deleted, 9),
                (OperandId::B, "Vertex", Relation::Deleted, 7),
            ]),
        );
        assert!(
            out.history.generated.is_empty(),
            "cut generates no new elements"
        );

        assert_histories_are_coherent(
            &backend,
            [(&a, OperandId::A), (&b, OperandId::B)],
            &out.shape,
            &out.history,
        );
    }

    #[test]
    fn the_same_boolean_twice_yields_the_same_history() {
        let backend = OcctBackend::new();
        let (a, b) = overlapping_boxes(&backend);

        for (first, second) in [
            (backend.fuse(&a, &b, 0.0).unwrap(), backend.fuse(&a, &b, 0.0).unwrap()),
            (backend.cut(&a, &b, 0.0).unwrap(), backend.cut(&a, &b, 0.0).unwrap()),
        ] {
            assert_eq!(
                first.history.provenance, second.history.provenance,
                "identity is deterministic",
            );
            assert_eq!(
                relation_names(&first.history),
                relation_names(&second.history),
                "the relation lists are deterministic",
            );
        }
    }
}

#[cfg(test)]
mod curve_bridge_tests {
    //! The analytic curve helpers behind `Part.Circle`/`Part.Ellipse` and the
    //! explicit-knot `Part.BSplineCurve`: round-trip the OCCT side without
    //! involving the Python binding.

    use ferrocad_curves::{EdgeCurve, Ellipse, Vector3};
    use ferrocad_geom::GeometryBackend;

    use super::*;

    #[test]
    fn an_ellipse_round_trips_through_an_edge() {
        let backend = OcctBackend::new();
        let ellipse = Ellipse::with_axis(
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(0.0, 0.0, 1.0),
            Vector3::new(1.0, 0.0, 0.0),
            5.0,
            3.0,
        )
        .unwrap();
        let edge = backend
            .make_edge(&EdgeCurve::Ellipse(ellipse))
            .expect("an ellipse has an OCCT edge");

        let EdgeCurve::Ellipse(back) = backend.curve_of(&edge).unwrap() else {
            panic!("the ellipse edge's basis curve is an ellipse");
        };
        assert!((back.center().sub(&ellipse.center())).length() < 1e-9);
        assert!((back.major_radius() - 5.0).abs() < 1e-9);
        assert!((back.minor_radius() - 3.0).abs() < 1e-9);
        assert!((back.normal().sub(&ellipse.normal())).length() < 1e-9);
        assert!((back.x_axis().sub(&ellipse.x_axis())).length() < 1e-9);
    }

    /// The upstream `PartTestBSplineCurve` NURBS: four poles and the knots
    /// `(0, 0.5, 1)` with multiplicities `(3, 1, 3)` at degree 2.
    fn upstream_nurbs_poles() -> [Vector3; 4] {
        [
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 1.0, 0.0),
            Vector3::new(2.0, 0.0, 0.0),
            Vector3::new(1.0, -1.0, 0.0),
        ]
    }

    #[test]
    fn an_explicit_knot_vector_reads_back_from_occt() {
        let backend = OcctBackend::new();
        let poles = upstream_nurbs_poles();
        let state = backend
            .bspline_state(
                &poles,
                &[1.0; 4],
                &[0.0, 0.5, 1.0],
                &[3, 1, 3],
                2,
                false,
                true,
            )
            .expect("the upstream NURBS builds");

        assert_eq!(state.degree, 2);
        assert_eq!(state.poles.len(), 4);
        assert_eq!(state.knots.len(), 3);
        assert!(!state.periodic);
        assert_eq!(state.first_parameter, 0.0);
        assert_eq!(state.last_parameter, 1.0);
        assert_eq!(state.continuity, 2, "C1 at the inner knot (mult 1, degree 2)");

        // The same arrays also build the edge, exactly.
        let edge = backend
            .make_bspline_poles_mults_knots(
                &poles,
                &[1.0; 4],
                &[0.0, 0.5, 1.0],
                &[3, 1, 3],
                2,
                false,
                true,
            )
            .expect("the explicit B-spline has an edge");
        assert!(
            matches!(backend.curve_of(&edge), Ok(EdgeCurve::BSplineCurve(_))),
            "a B-spline now reports its poles, weights and knots"
        );
        assert_eq!(backend.elements(&edge, ElementKind::Edge).len(), 1);
    }

    /// A valid cubic with one simple interior knot: five poles, knots `(0, 1, 2)`
    /// with multiplicities `(4, 1, 4)`.
    fn cubic_poles() -> [Vector3; 5] {
        [
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 1.0, 0.0),
            Vector3::new(2.0, 0.0, 0.0),
            Vector3::new(3.0, 1.0, 0.0),
            Vector3::new(4.0, 0.0, 0.0),
        ]
    }

    #[test]
    fn every_bspline_edit_reports_the_state_it_produced() {
        let backend = OcctBackend::new();
        let poles = cubic_poles();
        let weights = [1.0; 5];
        let knots = [0.0, 1.0, 2.0];
        let mults = [4, 1, 4];

        let apply = |edit: BsplineEdit| {
            backend
                .bspline_edit_state(
                    &poles, &weights, &knots, &mults, 3, false, true, &edit,
                )
                .unwrap_or_else(|| panic!("{edit:?} should apply"))
        };

        let state = apply(BsplineEdit::IncreaseDegree { degree: 4 });
        assert_eq!(state.degree, 4, "IncreaseDegree raises the degree");

        let state = apply(BsplineEdit::IncreaseMultiplicity {
            index: 2,
            multiplicity: 2,
        });
        assert_eq!(state.mults, vec![4, 2, 4], "IncreaseMultiplicity(index)");

        let state = apply(BsplineEdit::IncreaseMultiplicityRange {
            from_index: 2,
            to_index: 2,
            multiplicity: 3,
        });
        assert_eq!(
            state.mults,
            vec![4, 3, 4],
            "IncreaseMultiplicity(from, to)"
        );

        let state = apply(BsplineEdit::IncrementMultiplicity {
            from_index: 2,
            to_index: 2,
            increment: 1,
        });
        assert_eq!(state.mults, vec![4, 2, 4], "IncrementMultiplicity");

        let state = apply(BsplineEdit::InsertKnots {
            knots: vec![1.5],
            multiplicities: vec![1],
            tolerance: 0.0,
            add: true,
        });
        assert_eq!(state.knots, vec![0.0, 1.0, 1.5, 2.0], "InsertKnots");
        assert_eq!(state.mults, vec![4, 1, 1, 4]);

        let state = apply(BsplineEdit::SetKnot {
            index: 2,
            value: 0.5,
            multiplicity: None,
        });
        assert_eq!(state.knots, vec![0.0, 0.5, 2.0], "SetKnot moves the knot");
        assert_eq!(state.mults, vec![4, 1, 4], "None keeps the multiplicity");

        // The trait method rebuilds the NURBS from the same read-back state.
        let curve = NurbsCurve::new(
            3,
            knots.to_vec(),
            mults.to_vec(),
            poles.to_vec(),
            weights.to_vec(),
        )
        .expect("the cubic is a valid NURBS");
        let raised = backend
            .bspline_edit(&curve, &BsplineEdit::IncreaseDegree { degree: 4 })
            .expect("the trait edit applies");
        assert_eq!(raised.degree(), 4);
    }

    #[test]
    fn the_periodic_conversion_restructures_the_curve() {
        let backend = OcctBackend::new();
        let poles = [
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 1.0, 0.0),
            Vector3::new(2.0, 0.0, 0.0),
        ];
        let state = backend
            .bspline_state(&poles, &[1.0; 3], &[0.0, 1.0], &[3, 3], 2, false, true)
            .expect("the clamped quadratic builds");
        assert!(!state.periodic);
        assert_eq!(state.poles.len(), 3);

        // `SetPeriodic` is a structural change (the curve is not closed, so OCCT
        // drops the redundant pole); the state must come from OCCT, not from a
        // flag flip.
        let periodic = backend
            .bspline_periodic_state(
                &poles,
                &[1.0; 3],
                &[0.0, 1.0],
                &[3, 3],
                2,
                false,
                true,
                true,
            )
            .expect("SetPeriodic succeeds");
        assert!(periodic.periodic);
        assert_eq!(periodic.poles.len(), 2);
    }

    #[test]
    fn a_periodic_bspline_round_trips_through_an_edge() {
        use std::f64::consts::TAU;

        let backend = OcctBackend::new();
        // OCCT's own form for a full circle after `BRepBuilderAPI_NurbsConvert`:
        // three rational quadratic arcs, each knot doubled, period `2π`.
        let step = TAU / 3.0;
        let poles = [
            Vector3::new(5.0, 0.0, 10.0),
            Vector3::new(5.0, 8.660_254_037_844_387, 10.0),
            Vector3::new(-2.5, 4.330_127_018_922_193, 10.0),
            Vector3::new(-10.0, 0.0, 10.0),
            Vector3::new(-2.5, -4.330_127_018_922_193, 10.0),
            Vector3::new(5.0, -8.660_254_037_844_387, 10.0),
        ];
        let weights = [1.0, 0.5, 1.0, 0.5, 1.0, 0.5];
        let knots = [0.0, step, 2.0 * step, TAU];
        let mults = [2, 2, 2, 2];

        let edge = backend
            .make_bspline_poles_mults_knots(&poles, &weights, &knots, &mults, 2, true, true)
            .expect("a periodic spline has an edge");
        let EdgeCurve::BSplineCurve(curve) = backend.curve_of(&edge).unwrap() else {
            panic!("a periodic spline reports its B-spline form");
        };
        assert!(curve.is_periodic());
        assert_eq!(curve.degree(), 2);
        assert_eq!(curve.poles().len(), 6);
        assert_eq!(curve.weights(), &weights[..]);
        assert_eq!(curve.knots(), &knots[..]);
        assert_eq!(curve.mults(), &mults[..]);
        assert!((curve.first() - 0.0).abs() < 1e-12);
        assert!((curve.last() - TAU).abs() < 1e-12);

        // Parameter 0 is the joint at `+X`; the period end returns to it.
        let start = curve.point_at(0.0).unwrap();
        assert!((start.sub(&Vector3::new(5.0, 0.0, 10.0))).length() < 1e-9);
        assert!((curve.point_at(TAU).unwrap().sub(&start)).length() < 1e-9);

        // `make_edge` rebuilds the same periodic curve, not a clamped copy.
        let rebuilt = backend
            .make_edge(&EdgeCurve::BSplineCurve(curve.clone()))
            .expect("the periodic curve has an edge");
        let EdgeCurve::BSplineCurve(back) = backend.curve_of(&rebuilt).unwrap() else {
            panic!("the rebuilt edge still reports a B-spline");
        };
        assert!(back.is_periodic());
        assert_eq!(back.poles().len(), 6);
        for parameter in [0.0, 0.4, 1.7, 4.2, TAU - 0.1] {
            let point = back.point_at(parameter).unwrap();
            assert!(
                point.sub(&curve.point_at(parameter).unwrap()).length() < 1e-9,
                "the rebuilt curve moved at {parameter}"
            );
            let radius = (point.x * point.x + point.y * point.y).sqrt();
            assert!((radius - 5.0).abs() < 1e-9);
        }
    }

    #[test]
    fn the_resolution_is_reported_by_occt() {
        let backend = OcctBackend::new();
        let poles = upstream_nurbs_poles();
        let resolution = backend
            .bspline_resolution(
                &poles,
                &[1.0; 4],
                &[0.0, 0.5, 1.0],
                &[3, 1, 3],
                2,
                false,
                true,
                0.5,
            )
            .expect("the resolution is finite");
        assert!(resolution > 0.0);
    }
}

#[cfg(test)]
mod shape_query_tests {
    //! The `Shape.countElement`/`Edge.Degenerated`/`Edge.isSeam`/
    //! `ParameterRange`/`Shape.isEqual` backend queries, against real OCCT
    //! primitives.

    use std::f64::consts::TAU;

    use ferrocad_geom::{ElementKind, GeometryBackend};

    use super::*;

    fn box_shape() -> Shape {
        OcctBackend::new().make_box(2.0, 3.0, 4.0).expect("a box")
    }

    #[test]
    fn count_element_counts_a_boxes_topology() {
        let backend = OcctBackend::new();
        let shape = box_shape();

        assert_eq!(backend.count_sub_shapes(&shape, "Face").unwrap(), 6);
        assert_eq!(backend.count_sub_shapes(&shape, "Edge").unwrap(), 12);
        assert_eq!(backend.count_sub_shapes(&shape, "Vertex").unwrap(), 8);
        assert_eq!(backend.count_sub_shapes(&shape, "Solid").unwrap(), 1);
        assert_eq!(backend.count_sub_shapes(&shape, "Shell").unwrap(), 1);
        assert_eq!(backend.count_sub_shapes(&shape, "Compound").unwrap(), 0);
        assert_eq!(backend.count_sub_shapes(&shape, "CompSolid").unwrap(), 0);

        // Upstream matches a prefix of the spelling.
        assert_eq!(backend.count_sub_shapes(&shape, "Faces").unwrap(), 6);
        // `SubShape` is the direct children, here the one solid.
        assert_eq!(backend.count_sub_shapes(&shape, "SubShape").unwrap(), 1);
        // An unknown spelling counts zero, as upstream's silent type lookup.
        assert_eq!(backend.count_sub_shapes(&shape, "Bogus").unwrap(), 0);
    }

    #[test]
    fn a_cone_apex_has_a_degenerate_edge() {
        let backend = OcctBackend::new();
        let cone = backend
            .make_cone(5.0, 0.0, 10.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
            .expect("a cone with an apex");

        let edges = backend.elements(&cone, ElementKind::Edge);
        assert!(
            edges
                .iter()
                .any(|edge| backend.is_degenerate(&edge.shape).unwrap()),
            "the apex edge collapses to a point"
        );

        let box_shape = box_shape();
        assert!(
            backend
                .elements(&box_shape, ElementKind::Edge)
                .iter()
                .all(|edge| !backend.is_degenerate(&edge.shape).unwrap()),
            "a box has no degenerate edge"
        );
    }

    #[test]
    fn a_cylinder_seam_is_closed_on_its_face() {
        let backend = OcctBackend::new();
        let cylinder = backend
            .make_cylinder(5.0, 10.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
            .expect("a cylinder");
        let edges = backend.elements(&cylinder, ElementKind::Edge);
        let faces = backend.elements(&cylinder, ElementKind::Face);

        assert!(
            edges.iter().any(|edge| faces
                .iter()
                .any(|face| backend.is_seam(&edge.shape, &face.shape).unwrap())),
            "a full cylinder has a seam edge"
        );

        let box_shape = box_shape();
        let box_edges = backend.elements(&box_shape, ElementKind::Edge);
        let box_faces = backend.elements(&box_shape, ElementKind::Face);
        assert!(
            box_edges.iter().all(|edge| box_faces
                .iter()
                .all(|face| !backend.is_seam(&edge.shape, &face.shape).unwrap())),
            "a box has no seam edge"
        );
    }

    #[test]
    fn parameter_ranges_match_the_face_and_edge_geometry() {
        let backend = OcctBackend::new();
        let cylinder = backend
            .make_cylinder(5.0, 10.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
            .expect("a cylinder");
        let face = backend.elements(&cylinder, ElementKind::Face)[0]
            .shape
            .clone();
        let (u0, u1, v0, v1) = backend.face_parameter_range(&face).unwrap();
        assert!((u1 - u0 - TAU).abs() < 1e-6, "a full turn in U");
        assert!((v1 - v0 - 10.0).abs() < 1e-6, "the cylinder's height in V");

        let box_shape = box_shape();
        let edge = backend.elements(&box_shape, ElementKind::Edge)[0]
            .shape
            .clone();
        let (first, last) = backend.edge_parameter_range(&edge).unwrap();
        assert!(first.is_finite() && last.is_finite());
        assert!(
            [2.0, 3.0, 4.0]
                .iter()
                .any(|length| ((last - first) - length).abs() < 1e-9),
            "a box edge spans one of the box's dimensions: {first}..{last}"
        );
    }

    #[test]
    fn a_bicylinders_volume_and_area_are_integrated_adaptively() {
        // Two perpendicular cylinders whose radii nearly match. The common is a
        // correct solid, but its trimming curves turn sharply at the ends of each
        // loop, and the fixed-order Gauss rule used to report a volume ~4.5e-4
        // high and an area ~2.7e-4 high. The adaptive mass integration must reach
        // the closed-form values (ferrocad/ferrocad#106).
        let backend = OcctBackend::new();
        let a = backend
            .make_cylinder(5.0, 30.0, Vector3::new(-15.0, 0.0, 0.0), Vector3::new(1.0, 0.0, 0.0))
            .expect("the first cylinder");
        let b = backend
            .make_cylinder(4.99, 30.0, Vector3::new(0.0, -15.0, 0.0), Vector3::new(0.0, 1.0, 0.0))
            .expect("the second cylinder");
        let common = backend
            .common(&a, &b, 0.0)
            .expect("the cylinders intersect")
            .shape;

        let mass = backend.mass_properties(&common).expect("mass properties");
        // 4 ∫ sqrt(r1² - z²) sqrt(r2² - z²) dz over [-r2, r2].
        assert!(
            (mass.volume - 664.660_880_726_467_4).abs() < 1e-5,
            "volume {}",
            mass.volume
        );
        assert!(
            (mass.area - 399.198_641_460_3).abs() < 1e-4,
            "area {}",
            mass.area
        );
    }

    #[test]
    fn mass_properties_are_stable_far_from_the_origin() {
        // Mass properties are integrated in a frame centred on the body; a body
        // moved far away must report the same volume and area and a centre whose
        // offset is exactly the move. (Gauss-Kronrod at x = 100000 used to take
        // minutes on a small trimmed torus.)
        use ferrocad_types::Rotation;

        let backend = OcctBackend::new();
        let local = backend.make_box(2.0, 3.0, 4.0).expect("a box");
        let base = backend.mass_properties(&local).expect("mass properties");
        let offset = Vector3::new(100_000.0, -200_000.0, 50_000.0);
        let far_shape = backend
            .moved(&local, &Placement::new(offset, Rotation::identity()))
            .expect("a moved box");
        let far = backend
            .mass_properties(&far_shape)
            .expect("mass properties");

        assert!((far.volume - base.volume).abs() < 1e-9, "volume {}", far.volume);
        assert!((far.area - base.area).abs() < 1e-9, "area {}", far.area);
        let centre = far.center_of_mass;
        assert!((centre.x - base.center_of_mass.x - offset.x).abs() < 1e-6, "centre {centre:?}");
        assert!((centre.y - base.center_of_mass.y - offset.y).abs() < 1e-6, "centre {centre:?}");
        assert!((centre.z - base.center_of_mass.z - offset.z).abs() < 1e-6, "centre {centre:?}");
    }

    #[test]
    fn a_boolean_far_from_the_origin_finds_the_same_overlap() {
        // A ball 0.00002 larger than the cavity it sits in shares a thin shell
        // with the body. At x = 100000 the kernel's absolute classifier called
        // the whole ball part of the wall (interference = the ball); the boolean
        // is built in a frame centred on its operands, so both placements find
        // the sliver.
        use ferrocad_types::Rotation;

        let backend = OcctBackend::new();
        let offset = Vector3::new(100_000.0, -200_000.0, 50_000.0);
        let pair = |at: Vector3| {
            let block = backend.make_box(0.4, 0.4, 0.4).expect("a block");
            let cavity = backend
                .make_sphere(0.1, Vector3::new(0.2, 0.2, 0.2))
                .expect("a cavity");
            let socket = backend.cut(&block, &cavity, 0.0).expect("a socket").shape;
            let ball = backend
                .make_sphere(0.10002, Vector3::new(0.2, 0.2, 0.2))
                .expect("a ball");
            let place = Placement::new(at, Rotation::identity());
            (
                backend.moved(&socket, &place).expect("a moved socket"),
                backend.moved(&ball, &place).expect("a moved ball"),
            )
        };
        let sliver = |(a, b): (Shape, Shape)| {
            let common = backend.common(&a, &b, 0.0).expect("a common").shape;
            backend
                .mass_properties(&common)
                .map(|mass| mass.volume)
                .expect("the sliver's volume")
        };
        let near = sliver(pair(Vector3::zero()));
        let far = sliver(pair(offset));

        // 4 pi r^2 t for a 0.00002 shell at r = 0.1.
        let expected = 4.0 * std::f64::consts::PI * 0.01 * 0.00002;
        assert!((near - expected).abs() < 1e-9, "near {near} expected {expected}");
        assert!((far - near).abs() < 1e-12, "far {far} near {near}");
    }

    #[test]
    fn a_torus_and_a_sphere_that_just_touch_leave_a_sliver() {
        // The sphere of radius 37999.99999 reaches 0.00001 into the torus's outer
        // equator (30000 + 8000). The cut must leave the torus minus a thin lens.
        // With the torus built from a revolved circle the face is turned inside
        // out and the near-tangent boolean reports the unchanged torus.
        let backend = OcctBackend::new();
        let torus = backend
            .make_torus(
                30_000.0,
                8_000.0,
                Vector3::zero(),
                Vector3::new(0.0, 0.0, 1.0),
                0.0,
                std::f64::consts::TAU,
                std::f64::consts::TAU,
            )
            .expect("a torus");
        let sphere = backend
            .make_sphere(37_999.99999, Vector3::zero())
            .expect("a sphere");
        let cut = backend.cut(&torus, &sphere, 0.0).expect("a cut").shape;
        let mass = backend.mass_properties(&cut).expect("mass properties");

        assert!(
            (mass.volume - 1.433_155_661_6).abs() < 0.1,
            "volume {}",
            mass.volume
        );
    }

    #[test]
    fn is_equal_requires_the_same_orientation() {
        let backend = OcctBackend::new();
        let box_shape = box_shape();

        // A separate handle around the same TShape, location and orientation.
        let same = {
            let occt = downcast(&box_shape).unwrap();
            let guard = occt.borrow();
            erase(guard.as_ref().unwrap())
        };
        assert!(backend.is_equal(&box_shape, &same).unwrap());

        let reversed = backend.reversed(&box_shape).unwrap();
        assert!(
            backend.same_shape(&box_shape, &reversed),
            "reversing changes orientation only"
        );
        assert!(
            !backend.is_equal(&box_shape, &reversed).unwrap(),
            "isEqual sees the orientation difference"
        );
    }

    #[test]
    fn a_copy_has_a_new_tshape_and_the_same_geometry() {
        let backend = OcctBackend::new();
        let box_shape = box_shape();
        let copy = backend.copy_shape(&box_shape).expect("a deep copy");

        assert!(!backend.same_shape(&box_shape, &copy), "a new TShape");
        assert!(!backend.is_equal(&box_shape, &copy).unwrap());
        let original = backend.mass_properties(&box_shape).expect("box mass");
        let copied = backend.mass_properties(&copy).expect("copy mass");
        assert!(
            (original.volume - copied.volume).abs() < 1e-9,
            "the copy has the same volume"
        );
        assert!(
            (original.area - copied.area).abs() < 1e-9,
            "the copy has the same area"
        );
    }

    #[test]
    fn the_shape_hash_follows_is_same_not_orientation() {
        let backend = OcctBackend::new();
        let box_shape = box_shape();
        let hash = backend.shape_hash(&box_shape).unwrap();

        // Another handle around the same TShape hashes the same.
        let same = {
            let occt = downcast(&box_shape).unwrap();
            let guard = occt.borrow();
            erase(guard.as_ref().unwrap())
        };
        assert_eq!(backend.shape_hash(&same).unwrap(), hash);

        // Orientation is not part of `IsSame`, so it is not part of the hash.
        let reversed = backend.reversed(&box_shape).unwrap();
        assert_eq!(backend.shape_hash(&reversed).unwrap(), hash);

        // A deep copy is a different TShape and hashes differently.
        let copy = backend.copy_shape(&box_shape).unwrap();
        assert_ne!(backend.shape_hash(&copy).unwrap(), hash);
    }
}

#[cfg(test)]
mod geometry_query_tests {
    //! The closest-point, closedness, tolerance and parameter-evaluation
    //! queries (`Shape.distToShape`/`isClosed`/`getTolerance`, `Edge.valueAt`
    //! and `Face.valueAt`) against real OCCT primitives.

    use std::f64::consts::{FRAC_PI_2, PI};

    use ferrocad_curves::LineSegment;
    use ferrocad_geom::{ElementKind, GeometryBackend};
    use ferrocad_types::{Placement, Rotation};

    use super::*;

    fn placed_box(offset: Vector3) -> Shape {
        let backend = OcctBackend::new();
        backend
            .place(
                &backend.make_box(2.0, 2.0, 2.0).expect("a box"),
                &Placement {
                    base: offset,
                    rotation: Rotation::identity(),
                },
            )
            .expect("a placed box")
    }

    fn box_shape() -> Shape {
        OcctBackend::new().make_box(2.0, 3.0, 4.0).expect("a box")
    }

    /// A planar rectangular face on `z = 0`, from `(0, 0)` to `(width, height)`.
    fn rectangle_face(width: f64, height: f64) -> Shape {
        let backend = OcctBackend::new();
        let corners = [
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(width, 0.0, 0.0),
            Vector3::new(width, height, 0.0),
            Vector3::new(0.0, height, 0.0),
        ];
        let mut edges = Vec::with_capacity(4);
        for i in 0..4 {
            let segment =
                LineSegment::new(corners[i], corners[(i + 1) % 4]).expect("a rectangle side");
            edges.push(
                backend
                    .make_edge(&EdgeCurve::LineSegment(segment))
                    .expect("an edge"),
            );
        }
        let wire = backend.make_wire(&edges).expect("a wire");
        backend.make_face(&[wire]).expect("a face")
    }

    fn close(a: Vector3, b: Vector3) -> bool {
        a.distance(&b) < 1e-7
    }

    // --- dist_to_shape ---------------------------------------------------

    #[test]
    fn two_boxes_five_apart_report_the_gap_and_its_endpoints() {
        let backend = OcctBackend::new();
        let first = placed_box(Vector3::zero());
        let second = placed_box(Vector3::new(7.0, 0.0, 0.0));
        let result = backend.dist_to_shape(&first, &second).unwrap();

        assert!((result.distance - 5.0).abs() < 1e-9, "{}", result.distance);
        assert!(close(
            result.first,
            Vector3::new(2.0, result.first.y, result.first.z)
        ));
        assert!(close(
            result.second,
            Vector3::new(7.0, result.first.y, result.first.z)
        ));
        assert!((result.first.distance(&result.second) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn intersecting_boxes_are_zero_apart() {
        let backend = OcctBackend::new();
        let first = placed_box(Vector3::zero());
        let second = placed_box(Vector3::new(1.0, 1.0, 1.0));
        let result = backend.dist_to_shape(&first, &second).unwrap();

        assert!(result.distance.abs() < 1e-9, "{}", result.distance);
        assert!(close(result.first, result.second));
    }

    #[test]
    fn a_vertex_and_a_face_report_both_closest_points() {
        let backend = OcctBackend::new();
        let face = rectangle_face(2.0, 3.0);
        let vertex = backend
            .make_vertex(Vector3::new(1.0, 1.5, 5.0))
            .expect("a vertex");

        let result = backend.dist_to_shape(&vertex, &face).unwrap();
        assert!((result.distance - 5.0).abs() < 1e-9, "{}", result.distance);
        assert!(
            close(result.first, Vector3::new(1.0, 1.5, 5.0)),
            "{:?}",
            result.first
        );
        assert!(
            close(result.second, Vector3::new(1.0, 1.5, 0.0)),
            "{:?}",
            result.second
        );

        // The pair follows the operand order, so swapping swaps the points.
        let swapped = backend.dist_to_shape(&face, &vertex).unwrap();
        assert!(close(swapped.first, result.second));
        assert!(close(swapped.second, result.first));
        assert!((swapped.distance - result.distance).abs() < 1e-9);
    }

    // --- is_closed -------------------------------------------------------

    #[test]
    fn a_box_solid_is_closed() {
        let backend = OcctBackend::new();
        assert!(backend.is_closed(&box_shape()).unwrap());
    }

    #[test]
    fn an_open_shell_and_a_bare_face_are_not_closed() {
        let backend = OcctBackend::new();
        let box_shape = box_shape();
        let face = backend.elements(&box_shape, ElementKind::Face)[0]
            .shape
            .clone();
        assert!(!backend.is_closed(&face).unwrap(), "a bare face is open");

        let open_shell = backend
            .make_shell(std::slice::from_ref(&face))
            .expect("a one-face shell");
        assert!(
            !backend.is_closed(&open_shell).unwrap(),
            "one face leaves free boundaries"
        );
    }

    #[test]
    fn a_wire_and_an_edge_are_closed_when_they_have_no_free_ends() {
        let backend = OcctBackend::new();

        let circle =
            Circle::new(Vector3::zero(), Vector3::new(0.0, 0.0, 1.0), 2.0).expect("a circle");
        let circle_edge = backend
            .make_edge(&EdgeCurve::Circle(circle))
            .expect("a circle edge");
        assert!(
            backend.is_closed(&circle_edge).unwrap(),
            "a circle edge closes on itself"
        );
        let closed_wire = backend
            .make_wire(std::slice::from_ref(&circle_edge))
            .expect("a circle wire");
        assert!(backend.is_closed(&closed_wire).unwrap());

        let segment =
            LineSegment::new(Vector3::zero(), Vector3::new(1.0, 0.0, 0.0)).expect("a segment");
        let segment_edge = backend
            .make_edge(&EdgeCurve::LineSegment(segment))
            .expect("a segment edge");
        assert!(!backend.is_closed(&segment_edge).unwrap());
        let open_wire = backend
            .make_wire(std::slice::from_ref(&segment_edge))
            .expect("a segment wire");
        assert!(!backend.is_closed(&open_wire).unwrap());
    }

    #[test]
    fn a_cylinders_shell_is_closed() {
        let backend = OcctBackend::new();
        let cylinder = backend
            .make_cylinder(5.0, 10.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
            .expect("a cylinder");
        let shells = backend.elements(&cylinder, ElementKind::Shell);
        assert_eq!(shells.len(), 1);
        assert!(backend.is_closed(&shells[0].shape).unwrap());
    }

    // --- shape_tolerance -------------------------------------------------

    #[test]
    fn a_fresh_box_reports_a_positive_kernel_tolerance() {
        let backend = OcctBackend::new();
        let box_shape = box_shape();
        let tolerance = backend.shape_tolerance(&box_shape).unwrap();
        assert!(tolerance.is_finite() && tolerance > 0.0, "{tolerance}");

        for kind in [ElementKind::Vertex, ElementKind::Edge, ElementKind::Face] {
            let element = &backend.elements(&box_shape, kind)[0].shape;
            let tolerance = backend.shape_tolerance(element).unwrap();
            assert!(
                tolerance.is_finite() && tolerance > 0.0,
                "{kind:?}: {tolerance}"
            );
        }
    }

    // --- value_at --------------------------------------------------------

    #[test]
    fn a_box_edge_maps_its_parameter_endpoints_to_vertices() {
        let backend = OcctBackend::new();
        let unit = backend.make_box(1.0, 1.0, 1.0).expect("a unit box");
        let edge = backend.elements(&unit, ElementKind::Edge)[0].shape.clone();
        let (first, last) = backend.edge_parameter_range(&edge).unwrap();
        let start = backend.edge_value_at(&edge, first).unwrap();
        let end = backend.edge_value_at(&edge, last).unwrap();

        let vertices: Vec<Vector3> = backend
            .elements(&unit, ElementKind::Vertex)
            .iter()
            .map(|vertex| backend.vertex_point(&vertex.shape).expect("a vertex point"))
            .collect();
        assert!(
            vertices.iter().any(|vertex| close(*vertex, start)),
            "{start:?}"
        );
        assert!(vertices.iter().any(|vertex| close(*vertex, end)), "{end:?}");
        assert!((start.distance(&end) - 1.0).abs() < 1e-9);

        // A line's parameter is arc length, so the midpoint is the midpoint.
        let middle = backend.edge_value_at(&edge, 0.5 * (first + last)).unwrap();
        let expected = start.add(&end).scale(0.5);
        assert!(close(middle, expected), "{middle:?} != {expected:?}");
    }

    #[test]
    fn a_plane_face_evaluates_the_expected_point() {
        let backend = OcctBackend::new();
        let face = rectangle_face(2.0, 3.0);
        let (u0, u1, v0, v1) = backend.face_parameter_range(&face).unwrap();

        // A plane is affine in (u, v), so the middle of the parameter bounds is
        // the middle of the rectangle.
        let center = backend
            .face_value_at(&face, 0.5 * (u0 + u1), 0.5 * (v0 + v1))
            .unwrap();
        assert!(close(center, Vector3::new(1.0, 1.5, 0.0)), "{center:?}");

        let corners = [
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(2.0, 0.0, 0.0),
            Vector3::new(2.0, 3.0, 0.0),
            Vector3::new(0.0, 3.0, 0.0),
        ];
        for (u, v) in [(u0, v0), (u1, v0), (u1, v1), (u0, v1)] {
            let point = backend.face_value_at(&face, u, v).unwrap();
            assert!(
                corners.iter().any(|corner| close(*corner, point)),
                "{point:?} is not a rectangle corner"
            );
        }
    }

    #[test]
    fn a_sphere_face_evaluates_its_parameters_and_poles() {
        let backend = OcctBackend::new();
        let radius = 2.0;
        let sphere = backend
            .make_sphere(radius, Vector3::zero())
            .expect("a sphere");
        let face = backend.elements(&sphere, ElementKind::Face)[0]
            .shape
            .clone();
        let (u0, u1, v0, v1) = backend.face_parameter_range(&face).unwrap();

        // `Geom_SphericalSurface`: P(u, v) = R * (cos v cos u, cos v sin u, sin v)
        // with u in [0, 2*pi] and v in [-pi/2, pi/2].
        assert!((u0 - 0.0).abs() < 1e-9, "u0 = {u0}");
        assert!((u1 - 2.0 * PI).abs() < 1e-9, "u1 = {u1}");
        assert!((v0 + FRAC_PI_2).abs() < 1e-9, "v0 = {v0}");
        assert!((v1 - FRAC_PI_2).abs() < 1e-9, "v1 = {v1}");

        // (0, 0) is on the equator, on the surface's X axis.
        let equator = backend.face_value_at(&face, 0.0, 0.0).unwrap();
        assert!(
            close(equator, Vector3::new(radius, 0.0, 0.0)),
            "{equator:?}"
        );

        // Every u at v = +pi/2 is the north pole, every u at v = -pi/2 the south.
        let north = backend.face_value_at(&face, 0.0, v1).unwrap();
        assert!(close(north, Vector3::new(0.0, 0.0, radius)), "{north:?}");
        let south = backend.face_value_at(&face, PI, v0).unwrap();
        assert!(close(south, Vector3::new(0.0, 0.0, -radius)), "{south:?}");
    }

    #[test]
    fn value_at_rejects_the_wrong_shape_type() {
        let backend = OcctBackend::new();
        let box_shape = box_shape();
        let face = backend.elements(&box_shape, ElementKind::Face)[0]
            .shape
            .clone();
        let edge = backend.elements(&box_shape, ElementKind::Edge)[0]
            .shape
            .clone();

        let error = backend.edge_value_at(&face, 0.0).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<OcctError>(),
            Some(OcctError::InvalidInput { .. })
        ));

        let error = backend.face_value_at(&edge, 0.0, 0.0).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<OcctError>(),
            Some(OcctError::InvalidInput { .. })
        ));
    }

    // --- surface_data ----------------------------------------------------

    /// The `(u, v)` a surface's own frame assigns to `point`, matching the
    /// formulas `Part.Plane`/`Cylinder`/`Sphere.parameter` use.
    fn parameters(surface: &SurfaceData, point: Vector3) -> (f64, f64) {
        match surface {
            SurfaceData::Plane {
                origin,
                x_dir,
                y_dir,
                ..
            } => {
                let offset = point.sub(origin);
                (offset.dot(x_dir), offset.dot(y_dir))
            }
            SurfaceData::Cylinder {
                origin,
                axis,
                x_dir,
                direct,
                ..
            } => {
                let offset = point.sub(origin);
                let mut y_dir = axis.cross(x_dir);
                if !direct {
                    y_dir = y_dir.neg();
                }
                let mut u = offset.dot(&y_dir).atan2(offset.dot(x_dir));
                if u < 0.0 {
                    u += std::f64::consts::TAU;
                }
                (u, offset.dot(axis))
            }
            SurfaceData::Sphere {
                center,
                axis,
                x_dir,
                radius,
                direct,
            } => {
                let offset = point.sub(center);
                let mut y_dir = axis.cross(x_dir);
                if !direct {
                    y_dir = y_dir.neg();
                }
                let mut u = offset.dot(&y_dir).atan2(offset.dot(x_dir));
                if u < 0.0 {
                    u += std::f64::consts::TAU;
                }
                let v = (offset.dot(axis) / radius).clamp(-1.0, 1.0).asin();
                (u, v)
            }
            SurfaceData::Cone {
                origin,
                axis,
                x_dir,
                semi_angle,
                direct,
                ..
            } => {
                let offset = point.sub(origin);
                let mut y_dir = axis.cross(x_dir);
                if !direct {
                    y_dir = y_dir.neg();
                }
                let axial = offset.dot(axis);
                let radial = offset.sub(&axis.scale(axial));
                let mut u = radial.dot(&y_dir).atan2(radial.dot(x_dir));
                if u < 0.0 {
                    u += std::f64::consts::TAU;
                }
                (u, axial / semi_angle.cos())
            }
            SurfaceData::Torus {
                center,
                axis,
                x_dir,
                major_radius,
                direct,
                minor_radius: _,
            } => {
                let offset = point.sub(center);
                let mut y_dir = axis.cross(x_dir);
                if !direct {
                    y_dir = y_dir.neg();
                }
                let height = offset.dot(axis);
                let radial = offset.sub(&axis.scale(height));
                let mut u = radial.dot(&y_dir).atan2(radial.dot(x_dir));
                if u < 0.0 {
                    u += std::f64::consts::TAU;
                }
                let v = height.atan2(radial.length() - major_radius);
                (u, v)
            }
            SurfaceData::Other { .. } => panic!("a classified surface was expected"),
        }
    }

    #[test]
    fn a_box_face_is_a_plane_and_parameter_round_trips_exactly() {
        let backend = OcctBackend::new();
        let shape = box_shape();
        let face = backend.elements(&shape, ElementKind::Face)[0]
            .shape
            .clone();
        let surface = backend.surface_data(&face).expect("a box face has a surface");
        let SurfaceData::Plane {
            origin,
            x_dir,
            y_dir,
            normal,
        } = &surface
        else {
            panic!("a box face is planar, got {surface:?}");
        };

        // The frame is orthonormal and right-handed.
        assert!((x_dir.length() - 1.0).abs() < 1e-12);
        assert!((y_dir.length() - 1.0).abs() < 1e-12);
        assert!((normal.length() - 1.0).abs() < 1e-12);
        assert!(x_dir.dot(y_dir).abs() < 1e-12);
        assert!(normal.sub(&x_dir.cross(y_dir)).length() < 1e-12);

        // A point on the face's own parameter grid comes back exactly.
        let (u, v) = (0.3, 0.7);
        let point = backend.face_value_at(&face, u, v).unwrap();
        let expected = origin.add(&x_dir.scale(u)).add(&y_dir.scale(v));
        assert!(close(point, expected), "{point:?} != {expected:?}");
        let (u2, v2) = parameters(&surface, point);
        assert!((u2 - u).abs() < 1e-12, "u = {u2}");
        assert!((v2 - v).abs() < 1e-12, "v = {v2}");
        assert!(close(backend.face_value_at(&face, u2, v2).unwrap(), point));
    }

    #[test]
    fn a_cylinder_face_is_classified_and_parameter_round_trips() {
        let backend = OcctBackend::new();
        let shape = backend
            .make_cylinder(2.0, 5.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
            .expect("a cylinder");
        let faces = backend.elements(&shape, ElementKind::Face);
        let (face, surface) = faces
            .iter()
            .find_map(|face| match backend.surface_data(&face.shape) {
                Some(surface @ SurfaceData::Cylinder { .. }) => {
                    Some((face.shape.clone(), surface))
                }
                _ => None,
            })
            .expect("a cylindrical lateral face");
        let SurfaceData::Cylinder {
            origin,
            axis,
            x_dir,
            radius,
            ..
        } = &surface
        else {
            unreachable!();
        };
        assert!((radius - 2.0).abs() < 1e-12);
        assert!(axis.sub(&Vector3::new(0.0, 0.0, 1.0)).length() < 1e-12);
        assert!((origin.length()).abs() < 1e-12);
        assert!(x_dir.dot(axis).abs() < 1e-12);

        for (u, v) in [(0.0, 0.5), (0.7, 2.0), (5.5, 4.0)] {
            let point = backend.face_value_at(&face, u, v).unwrap();
            let (u2, v2) = parameters(&surface, point);
            assert!((u2 - u).abs() < 1e-9, "u {u} -> {u2}");
            assert!((v2 - v).abs() < 1e-9, "v {v} -> {v2}");
            let back = backend.face_value_at(&face, u2, v2).unwrap();
            assert!(close(back, point), "{back:?} != {point:?}");
        }
    }

    #[test]
    fn a_sphere_face_is_classified_and_parameter_round_trips() {
        let backend = OcctBackend::new();
        let shape = backend
            .make_sphere(2.0, Vector3::new(1.0, 2.0, 3.0))
            .expect("a sphere");
        let face = backend.elements(&shape, ElementKind::Face)[0]
            .shape
            .clone();
        let surface = backend.surface_data(&face).expect("a sphere face has a surface");
        let SurfaceData::Sphere {
            center,
            axis,
            x_dir,
            radius,
            ..
        } = &surface
        else {
            panic!("a sphere face is spherical, got {surface:?}");
        };
        assert!((radius - 2.0).abs() < 1e-12);
        assert!(center.sub(&Vector3::new(1.0, 2.0, 3.0)).length() < 1e-12);
        assert!(axis.sub(&Vector3::new(0.0, 0.0, 1.0)).length() < 1e-12);
        assert!(x_dir.dot(axis).abs() < 1e-12);

        for (u, v) in [(0.0, 0.0), (0.8, 0.4), (4.0, -1.2)] {
            let point = backend.face_value_at(&face, u, v).unwrap();
            let (u2, v2) = parameters(&surface, point);
            assert!((u2 - u).abs() < 1e-9, "u {u} -> {u2}");
            assert!((v2 - v).abs() < 1e-9, "v {v} -> {v2}");
            let back = backend.face_value_at(&face, u2, v2).unwrap();
            assert!(close(back, point), "{back:?} != {point:?}");
        }
    }

    #[test]
    fn cone_and_torus_faces_are_classified_and_parameter_round_trips() {
        let backend = OcctBackend::new();
        let cone = backend
            .make_cone(
                2.0,
                1.0,
                4.0,
                Vector3::zero(),
                Vector3::new(0.0, 0.0, 1.0),
            )
            .expect("a cone");
        let faces = backend.elements(&cone, ElementKind::Face);
        let (face, surface) = faces
            .iter()
            .find_map(|face| match backend.surface_data(&face.shape) {
                Some(surface @ SurfaceData::Cone { .. }) => Some((face.shape.clone(), surface)),
                _ => None,
            })
            .expect("a conical face");
        let SurfaceData::Cone {
            origin,
            axis,
            x_dir,
            radius,
            semi_angle,
            ..
        } = &surface
        else {
            unreachable!();
        };
        assert!((radius - 2.0).abs() < 1e-9);
        assert!(semi_angle.is_finite() && semi_angle.abs() > 0.0);
        assert!(x_dir.dot(axis).abs() < 1e-12);
        let _ = origin;

        for (u, v) in [(0.0, 0.0), (0.8, 1.5), (4.0, 3.0)] {
            let point = backend.face_value_at(&face, u, v).unwrap();
            let (u2, v2) = parameters(&surface, point);
            assert!((u2 - u).abs() < 1e-9, "u {u} -> {u2}");
            assert!((v2 - v).abs() < 1e-9, "v {v} -> {v2}");
            let back = backend.face_value_at(&face, u2, v2).unwrap();
            assert!(close(back, point), "{back:?} != {point:?}");
        }

        // A non-face reports no surface at all.
        let edge = backend.elements(&cone, ElementKind::Edge)[0].shape.clone();
        assert!(backend.surface_data(&edge).is_none());
    }
}

#[cfg(test)]
mod tessellation_tests {
    //! Both deflections decide the mesh. OCCT only ever received the linear value,
    //! so `Shape.tessellate(deflection, angular)` ignored `angular` and every coarse
    //! deflection of a sphere produced the same 304-triangle mesh.

    use ferrocad_geom::TessellationOptions;

    use super::*;

    fn sphere() -> Shape {
        OcctBackend::new()
            .make_sphere(10.0, Vector3::new(0.0, 0.0, 0.0))
            .expect("a sphere")
    }

    fn triangle_count(linear: f64, angular: f64) -> usize {
        OcctBackend::new()
            .tessellate(
                &sphere(),
                &TessellationOptions {
                    linear_deflection: Some(linear),
                    angular_deflection: angular,
                    relative: false,
                },
            )
            .expect("a tessellation")
            .triangles
            .len()
            / 3
    }

    #[test]
    fn angular_deflection_changes_the_triangle_count() {
        // A fresh shape each time: OCCT stores the triangulation on the shape and
        // keeps it when the next request is not finer, so reusing one shape would
        // measure the cache, not the deflection.
        let coarse = triangle_count(2.0, 2.0);
        // The display mesh keeps the two degenerate pole triangles the Python
        // `tessellate` weld drops, so this is 48, not the 46 facets a script sees.
        assert!(coarse < 100, "a coarse sphere must be small, got {coarse}");
        assert!(
            triangle_count(2.0, 1.0) > coarse,
            "a smaller angular deflection must refine the mesh"
        );
        assert!(
            triangle_count(0.5, 0.2) > triangle_count(2.0, 1.0),
            "a tighter linear deflection must refine the mesh"
        );
    }

    #[test]
    fn a_non_positive_angular_deflection_is_rejected() {
        let shape = sphere();
        for angular in [0.0, -0.5, f64::NAN, std::f64::consts::PI] {
            let result = OcctBackend::new().tessellate(
                &shape,
                &TessellationOptions {
                    linear_deflection: Some(1.0),
                    angular_deflection: angular,
                    relative: false,
                },
            );
            assert!(result.is_err(), "angular {angular} must be rejected");
        }
    }
}

#[cfg(test)]
mod primitive_guard_tests {
    //! F6: degenerate primitive input is refused at the seam, before an OCCT
    //! constructor that raises (and, through the un-checked `_new` shims, aborts
    //! the process) can see it.

    use ferrocad_curves::LineSegment;
    use ferrocad_geom::InvalidReason;

    use super::*;

    fn origin() -> Vector3 {
        Vector3::new(0.0, 0.0, 0.0)
    }

    fn up() -> Vector3 {
        Vector3::new(0.0, 0.0, 1.0)
    }

    fn assert_refused(label: &str, backend: &OcctBackend, result: Result<Shape, GeomError>) {
        let error = match result {
            Ok(_) => panic!("{label} was accepted; the kernel constructor would have aborted"),
            Err(error) => error,
        };
        assert!(
            matches!(
                backend.classify(&error),
                FailureKind::Invalid {
                    reason: InvalidReason::NonPositiveValue,
                    ..
                }
            ),
            "{label} must be a domain refusal, got {error}"
        );
    }

    #[test]
    fn degenerate_box_dimensions_are_refused() {
        let backend = OcctBackend::new();
        for (label, result) in [
            ("zero length", backend.make_box(0.0, 10.0, 10.0)),
            ("negative width", backend.make_box(10.0, -1.0, 10.0)),
            (
                "infinite height",
                backend.make_box(10.0, 10.0, f64::INFINITY),
            ),
            ("NaN length", backend.make_box(f64::NAN, 10.0, 10.0)),
        ] {
            assert_refused(label, &backend, result);
        }
    }

    #[test]
    fn degenerate_cylinder_inputs_are_refused() {
        let backend = OcctBackend::new();
        for (label, result) in [
            (
                "zero radius",
                backend.make_cylinder(0.0, 10.0, origin(), up()),
            ),
            (
                "negative radius",
                backend.make_cylinder(-2.0, 10.0, origin(), up()),
            ),
            (
                "zero height",
                backend.make_cylinder(2.0, 0.0, origin(), up()),
            ),
            (
                "non-finite direction",
                backend.make_cylinder(2.0, 10.0, origin(), Vector3::new(f64::NAN, 0.0, 1.0)),
            ),
        ] {
            assert_refused(label, &backend, result);
        }
    }

    #[test]
    fn degenerate_sphere_and_cone_inputs_are_refused() {
        let backend = OcctBackend::new();
        for (label, result) in [
            ("zero sphere", backend.make_sphere(0.0, origin())),
            ("negative sphere", backend.make_sphere(-1.0, origin())),
            (
                "zero cone height",
                backend.make_cone(2.0, 2.0, 0.0, origin(), up()),
            ),
            (
                "negative cone radius",
                backend.make_cone(-1.0, 2.0, 10.0, origin(), up()),
            ),
            (
                "two zero cone radii",
                backend.make_cone(0.0, 0.0, 10.0, origin(), up()),
            ),
        ] {
            assert_refused(label, &backend, result);
        }
    }

    #[test]
    fn a_zero_angle_revolve_is_refused_but_a_real_sweep_builds() {
        let backend = OcctBackend::new();
        let segment = LineSegment::new(Vector3::new(0.0, 5.0, 0.0), Vector3::new(10.0, 5.0, 0.0))
            .expect("a non-degenerate segment");
        let edge = backend
            .make_edge(&EdgeCurve::LineSegment(segment))
            .expect("the seam builds a line edge");
        let axis = Vector3::new(1.0, 0.0, 0.0);

        assert_refused(
            "zero angle",
            &backend,
            backend.revolve(&edge, origin(), axis, 0.0),
        );
        assert!(
            backend
                .revolve(&edge, origin(), axis, std::f64::consts::TAU)
                .is_ok(),
            "the non-degenerate sweep still builds"
        );
    }

    #[test]
    fn the_guards_do_not_reject_valid_primitives() {
        let backend = OcctBackend::new();
        assert!(backend.make_box(1.0, 2.0, 3.0).is_ok());
        assert!(backend.make_cylinder(1.0, 2.0, origin(), up()).is_ok());
        assert!(backend.make_sphere(1.0, origin()).is_ok());
        assert!(
            backend.make_cone(0.0, 2.0, 3.0, origin(), up()).is_ok(),
            "a cone may taper to a point"
        );
        assert!(
            backend.make_cone(2.0, 0.0, 3.0, origin(), up()).is_ok(),
            "or open to one"
        );
    }

    #[test]
    fn a_non_finite_offset_is_refused() {
        let backend = OcctBackend::new();
        let cube = backend.make_box(10.0, 10.0, 10.0).expect("a box");
        for (label, offset, tolerance) in [
            ("NaN distance", f64::NAN, 1e-7),
            ("infinite distance", f64::INFINITY, 1e-7),
            ("zero tolerance", 1.0, 0.0),
        ] {
            let error =
                crate::part_ops::offset_shape(&cube, offset, tolerance, false, false, 0, 0, false)
                    .expect_err(label);
            assert!(
                matches!(
                    backend.classify(&error),
                    FailureKind::Invalid {
                        reason: InvalidReason::NonPositiveValue,
                        ..
                    }
                ),
                "{label} must be a domain refusal, got {error}"
            );
        }
    }
}
