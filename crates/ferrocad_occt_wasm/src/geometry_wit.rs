//! The product-shaped geometry WIT guest (Slice 1), over the typed OCCT backend.
//!
//! Unlike the bench guest (`guest_wit.rs`), this calls `OcctBackend` directly
//! rather than `dispatch`. A product WIT boundary should not re-encode requests
//! through the internal wire codec, and it needs the real `GeomError` so it can
//! map `FailureKind`/`InvalidReason` onto the WIT `error` variant. The shape arena
//! is [`crate::arena`], not the raw ABI's, so the product component does not
//! compile the `alloc`/`invoke` transport or `ferrocad_occt_wasm_abi`.
//!
//! `tessellate-binary` returns the kernel's `encode_tessellation` body (with
//! part topology), not the addon `stage_meshes` FCMB `Row` codec: stage rows are
//! a host display structure, not kernel geometry. The codec is
//! [`ferrocad_geom::encode_tessellation`], the same body the native and raw
//! doorways return, so no wire crate is involved.

use std::sync::Once;

use ferrocad_geom::{
    ElementKind as GeomElementKind, FailureKind, GeometryBackend,
    InvalidReason as GeomInvalidReason, TessellationOptions as GeomTessellationOptions,
    UnsupportedOperation,
};
use ferrocad_occt::{OcctBackend, OcctError};
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};

wit_bindgen::generate!({
    path: "../ferrocad_geom_wit/wit",
    world: "geometry-kernel",
});

use self::exports::ferrocad::geometry::backend::{
    Guest, GuestShape, Shape as ShapeHandle, ShapeBorrow,
};
use self::exports::ferrocad::geometry::types::{
    Arc as WitArc, ArcOfHyperbola as WitArcOfHyperbola, ArcOfParabola as WitArcOfParabola,
    BezierCurve as WitBezierCurve, Bounds, BsplineCurve as WitBsplineCurve, CapabilitySet,
    Circle as WitCircle, Continuity as WitContinuity, Derivatives, EdgeCurve as WitEdgeCurve,
    ElementKind as WitElementKind, Ellipse as WitEllipse, EllipticalArc as WitEllipticalArc, Error,
    Hyperbola as WitHyperbola, InvalidError, InvalidReason as WitInvalidReason, KernelError,
    Line as WitLine, LineSegment as WitLineSegment, MassProperties, Mat4x4, MinMax, Orientation,
    Parabola as WitParabola, ParameterBounds, ParameterRange, Placement as WitPlacement,
    PrincipalProperties as WitPrincipalProperties, ShapeDistance, ShapeType, SurfacePeriodicity,
    TessellationOptions as WitTessellationOptions, ToleranceKind as WitToleranceKind, Uv, Vec3,
};

// The DTO conversions below name the generated types through this alias.
use self::exports::ferrocad::geometry::types as wit;

struct Component;

/// The exported `resource shape` payload: an id into the kernel arena.
struct ShapeRecord {
    id: u32,
}

impl Drop for ShapeRecord {
    fn drop(&mut self) {
        crate::arena::drop_shape(self.id);
    }
}

static INIT: Once = Once::new();

fn ensure_initialised() {
    INIT.call_once(|| crate::occt_init());
}

fn backend() -> OcctBackend {
    OcctBackend::new()
}

fn arena_get(id: u32) -> Result<ferrocad_geom::Shape, Error> {
    crate::arena::get(id).ok_or_else(|| {
        Error::Invalid(InvalidError {
            reason: WitInvalidReason::UnresolvableElement,
            message: "unknown shape handle".to_string(),
        })
    })
}

fn arena_insert(shape: ferrocad_geom::Shape) -> ShapeHandle {
    ShapeHandle::new(ShapeRecord {
        id: crate::arena::insert(shape),
    })
}

fn reason_to_wit(reason: GeomInvalidReason) -> WitInvalidReason {
    match reason {
        GeomInvalidReason::NonPositiveValue => WitInvalidReason::NonPositiveValue,
        GeomInvalidReason::EmptySelection => WitInvalidReason::EmptySelection,
        GeomInvalidReason::NullShape => WitInvalidReason::NullShape,
        GeomInvalidReason::EdgeNotOnShape => WitInvalidReason::EdgeNotOnShape,
        GeomInvalidReason::UnresolvableElement => WitInvalidReason::UnresolvableElement,
        GeomInvalidReason::DegenerateProfile => WitInvalidReason::DegenerateProfile,
        GeomInvalidReason::FilletOnFilletEdge => WitInvalidReason::FilletOnFilletEdge,
        GeomInvalidReason::RadiusExceedsLocalCurvature => {
            WitInvalidReason::RadiusExceedsLocalCurvature
        }
        GeomInvalidReason::Other(_) => WitInvalidReason::Other,
    }
}

/// Map a kernel error onto the WIT error variant.
///
/// `UnsupportedOperation` and `OcctError::NotDone` are checked before
/// `FailureKind`, because the trait's classification folds both into `Kernel`.
fn error_to_wit(error: ferrocad_geom::GeomError) -> Error {
    if let Some(unsupported) = error.downcast_ref::<UnsupportedOperation>() {
        return Error::Unsupported(unsupported.0.to_string());
    }
    if let Some(OcctError::NotDone { operation }) = error.downcast_ref::<OcctError>() {
        return Error::NotDone((*operation).to_string());
    }
    match backend().classify(&error) {
        FailureKind::Invalid { reason, message } => Error::Invalid(InvalidError {
            reason: reason_to_wit(reason),
            message,
        }),
        FailureKind::Kernel { operation, message } => Error::Kernel(KernelError {
            operation: operation.to_string(),
            message,
        }),
    }
}

fn invalid(reason: WitInvalidReason, message: &str) -> Error {
    Error::Invalid(InvalidError {
        reason,
        message: message.to_string(),
    })
}

fn to_vector(v: Vector3) -> Vec3 {
    Vec3 {
        x: v.x,
        y: v.y,
        z: v.z,
    }
}

fn vec3_from_array([x, y, z]: [f64; 3]) -> Vec3 {
    Vec3 { x, y, z }
}

fn mat4_to_wit(matrix: &Matrix4) -> Mat4x4 {
    Mat4x4 {
        m: matrix.m.to_vec(),
    }
}

fn principal_to_wit(properties: &ferrocad_geom::PrincipalProperties) -> WitPrincipalProperties {
    WitPrincipalProperties {
        symmetry_axis: properties.symmetry_axis,
        symmetry_point: properties.symmetry_point,
        moments: vec![
            properties.moments.0,
            properties.moments.1,
            properties.moments.2,
        ],
        axes: vec![
            to_vector(properties.axes.0),
            to_vector(properties.axes.1),
            to_vector(properties.axes.2),
        ],
        radius_of_gyration: vec![
            properties.radius_of_gyration.0,
            properties.radius_of_gyration.1,
            properties.radius_of_gyration.2,
        ],
    }
}

fn to_wit_vec3(v: Vec3) -> Vector3 {
    Vector3::new(v.x, v.y, v.z)
}

fn to_placement(placement: WitPlacement) -> Result<Placement, Error> {
    let q: [f64; 4] = placement.rotation.q.try_into().map_err(|_| {
        invalid(
            WitInvalidReason::Other,
            "rotation quaternion must be 4 values",
        )
    })?;
    Ok(Placement {
        base: to_wit_vec3(placement.base),
        rotation: Rotation {
            q,
            raw_axis: placement.rotation.raw_axis.map(to_wit_vec3),
        },
    })
}

fn to_element_kind(kind: WitElementKind) -> GeomElementKind {
    match kind {
        WitElementKind::Solid => GeomElementKind::Solid,
        WitElementKind::Shell => GeomElementKind::Shell,
        WitElementKind::Face => GeomElementKind::Face,
        WitElementKind::Wire => GeomElementKind::Wire,
        WitElementKind::Edge => GeomElementKind::Edge,
        WitElementKind::Vertex => GeomElementKind::Vertex,
    }
}

fn from_element_kind(kind: GeomElementKind) -> WitElementKind {
    match kind {
        GeomElementKind::Solid => WitElementKind::Solid,
        GeomElementKind::Shell => WitElementKind::Shell,
        GeomElementKind::Face => WitElementKind::Face,
        GeomElementKind::Wire => WitElementKind::Wire,
        GeomElementKind::Edge => WitElementKind::Edge,
        GeomElementKind::Vertex => WitElementKind::Vertex,
    }
}

fn to_tolerance_kind(kind: WitToleranceKind) -> ferrocad_geom::ToleranceKind {
    match kind {
        WitToleranceKind::All => ferrocad_geom::ToleranceKind::All,
        WitToleranceKind::Vertex => ferrocad_geom::ToleranceKind::Vertex,
        WitToleranceKind::Edge => ferrocad_geom::ToleranceKind::Edge,
        WitToleranceKind::Face => ferrocad_geom::ToleranceKind::Face,
        WitToleranceKind::Wire => ferrocad_geom::ToleranceKind::Wire,
        WitToleranceKind::Shell => ferrocad_geom::ToleranceKind::Shell,
        WitToleranceKind::Solid => ferrocad_geom::ToleranceKind::Solid,
    }
}

fn to_wit_continuity(continuity: ferrocad_geom::Continuity) -> WitContinuity {
    match continuity {
        ferrocad_geom::Continuity::C0 => WitContinuity::C0,
        ferrocad_geom::Continuity::G1 => WitContinuity::G1,
        ferrocad_geom::Continuity::C1 => WitContinuity::C1,
        ferrocad_geom::Continuity::G2 => WitContinuity::G2,
        ferrocad_geom::Continuity::C2 => WitContinuity::C2,
    }
}

fn curve_error(error: ferrocad_curves::CurveError) -> Error {
    invalid(
        WitInvalidReason::Other,
        &format!("invalid curve: {error:?}"),
    )
}

fn wit_circle(circle: &ferrocad_curves::Circle) -> WitCircle {
    WitCircle {
        center: to_vector(circle.center()),
        normal: to_vector(circle.normal()),
        x_axis: to_vector(circle.x_axis()),
        radius: circle.radius(),
    }
}

fn wit_ellipse(ellipse: &ferrocad_curves::Ellipse) -> WitEllipse {
    WitEllipse {
        center: to_vector(ellipse.center()),
        normal: to_vector(ellipse.normal()),
        x_axis: to_vector(ellipse.x_axis()),
        major_radius: ellipse.major_radius(),
        minor_radius: ellipse.minor_radius(),
    }
}

fn wit_hyperbola(hyperbola: &ferrocad_curves::Hyperbola) -> WitHyperbola {
    WitHyperbola {
        center: to_vector(hyperbola.center()),
        normal: to_vector(hyperbola.normal()),
        x_axis: to_vector(hyperbola.x_axis()),
        major_radius: hyperbola.major_radius(),
        minor_radius: hyperbola.minor_radius(),
    }
}

fn wit_parabola(parabola: &ferrocad_curves::Parabola) -> WitParabola {
    WitParabola {
        vertex: to_vector(parabola.vertex()),
        normal: to_vector(parabola.normal()),
        x_axis: to_vector(parabola.x_axis()),
        focal: parabola.focal(),
    }
}

fn circle_from_wit(circle: &WitCircle) -> Result<ferrocad_curves::Circle, Error> {
    ferrocad_curves::Circle::with_axis(
        to_wit_vec3(circle.center),
        to_wit_vec3(circle.normal),
        to_wit_vec3(circle.x_axis),
        circle.radius,
    )
    .map_err(curve_error)
}

fn ellipse_from_wit(ellipse: &WitEllipse) -> Result<ferrocad_curves::Ellipse, Error> {
    ferrocad_curves::Ellipse::with_axis(
        to_wit_vec3(ellipse.center),
        to_wit_vec3(ellipse.normal),
        to_wit_vec3(ellipse.x_axis),
        ellipse.major_radius,
        ellipse.minor_radius,
    )
    .map_err(curve_error)
}

fn hyperbola_from_wit(hyperbola: &WitHyperbola) -> Result<ferrocad_curves::Hyperbola, Error> {
    ferrocad_curves::Hyperbola::with_axis(
        to_wit_vec3(hyperbola.center),
        to_wit_vec3(hyperbola.normal),
        to_wit_vec3(hyperbola.x_axis),
        hyperbola.major_radius,
        hyperbola.minor_radius,
    )
    .map_err(curve_error)
}

fn parabola_from_wit(parabola: &WitParabola) -> Result<ferrocad_curves::Parabola, Error> {
    ferrocad_curves::Parabola::with_axis(
        to_wit_vec3(parabola.vertex),
        to_wit_vec3(parabola.normal),
        to_wit_vec3(parabola.x_axis),
        parabola.focal,
    )
    .map_err(curve_error)
}

fn edge_curve_from_wit(curve: WitEdgeCurve) -> Result<ferrocad_curves::EdgeCurve, Error> {
    use ferrocad_curves::{
        Arc, ArcOfHyperbola, ArcOfParabola, BezierCurve, EdgeCurve, EllipticalArc, Line,
        LineSegment, NurbsCurve,
    };
    Ok(match curve {
        WitEdgeCurve::Line(line) => EdgeCurve::Line(
            Line::new(to_wit_vec3(line.origin), to_wit_vec3(line.direction))
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::LineSegment(segment) => EdgeCurve::LineSegment(
            LineSegment::new(to_wit_vec3(segment.start), to_wit_vec3(segment.end))
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Circle(circle) => EdgeCurve::Circle(circle_from_wit(&circle)?),
        WitEdgeCurve::Arc(arc) => EdgeCurve::Arc(
            Arc::new(circle_from_wit(&arc.circle)?, arc.first, arc.last).map_err(curve_error)?,
        ),
        WitEdgeCurve::Ellipse(ellipse) => EdgeCurve::Ellipse(ellipse_from_wit(&ellipse)?),
        WitEdgeCurve::EllipticalArc(arc) => EdgeCurve::EllipticalArc(
            EllipticalArc::new(ellipse_from_wit(&arc.ellipse)?, arc.first, arc.last)
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Hyperbola(hyperbola) => EdgeCurve::Hyperbola(hyperbola_from_wit(&hyperbola)?),
        WitEdgeCurve::ArcOfHyperbola(arc) => EdgeCurve::ArcOfHyperbola(
            ArcOfHyperbola::new(hyperbola_from_wit(&arc.hyperbola)?, arc.first, arc.last)
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Parabola(parabola) => EdgeCurve::Parabola(parabola_from_wit(&parabola)?),
        WitEdgeCurve::ArcOfParabola(arc) => EdgeCurve::ArcOfParabola(
            ArcOfParabola::new(parabola_from_wit(&arc.parabola)?, arc.first, arc.last)
                .map_err(curve_error)?,
        ),
        WitEdgeCurve::Bezier(curve) => EdgeCurve::BezierCurve(
            BezierCurve::with_range(
                curve.poles.into_iter().map(to_wit_vec3).collect(),
                curve.weights,
                curve.first,
                curve.last,
            )
            .map_err(curve_error)?,
        ),
        WitEdgeCurve::Bspline(curve) => {
            let poles = curve.poles.into_iter().map(to_wit_vec3).collect();
            let nurbs = if curve.periodic {
                NurbsCurve::new_periodic(
                    curve.degree,
                    curve.knots,
                    curve.mults,
                    poles,
                    curve.weights,
                )
            } else {
                NurbsCurve::new(curve.degree, curve.knots, curve.mults, poles, curve.weights)
            }
            .map_err(curve_error)?;
            EdgeCurve::BSplineCurve(nurbs)
        }
    })
}

fn edge_curve_to_wit(curve: &ferrocad_curves::EdgeCurve) -> Result<WitEdgeCurve, Error> {
    use ferrocad_curves::EdgeCurve as R;
    Ok(match curve {
        R::Line(line) => WitEdgeCurve::Line(WitLine {
            origin: to_vector(line.origin()),
            direction: to_vector(line.direction()),
        }),
        R::LineSegment(segment) => WitEdgeCurve::LineSegment(WitLineSegment {
            start: to_vector(segment.start()),
            end: to_vector(segment.end()),
        }),
        R::Circle(circle) => WitEdgeCurve::Circle(wit_circle(circle)),
        R::Arc(arc) => WitEdgeCurve::Arc(WitArc {
            circle: wit_circle(&arc.circle()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::Ellipse(ellipse) => WitEdgeCurve::Ellipse(wit_ellipse(ellipse)),
        R::EllipticalArc(arc) => WitEdgeCurve::EllipticalArc(WitEllipticalArc {
            ellipse: wit_ellipse(&arc.ellipse()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::Hyperbola(hyperbola) => WitEdgeCurve::Hyperbola(wit_hyperbola(hyperbola)),
        R::ArcOfHyperbola(arc) => WitEdgeCurve::ArcOfHyperbola(WitArcOfHyperbola {
            hyperbola: wit_hyperbola(&arc.hyperbola()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::Parabola(parabola) => WitEdgeCurve::Parabola(wit_parabola(parabola)),
        R::ArcOfParabola(arc) => WitEdgeCurve::ArcOfParabola(WitArcOfParabola {
            parabola: wit_parabola(&arc.parabola()),
            first: arc.first(),
            last: arc.last(),
        }),
        R::BezierCurve(bezier) => WitEdgeCurve::Bezier(WitBezierCurve {
            poles: bezier.poles().iter().map(|pole| to_vector(*pole)).collect(),
            weights: bezier.weights().to_vec(),
            first: bezier.first(),
            last: bezier.last(),
        }),
        R::BSplineCurve(nurbs) => WitEdgeCurve::Bspline(WitBsplineCurve {
            degree: nurbs.degree(),
            knots: nurbs.knots().to_vec(),
            mults: nurbs.mults().to_vec(),
            poles: nurbs.poles().iter().map(|pole| to_vector(*pole)).collect(),
            weights: nurbs.weights().to_vec(),
            periodic: nurbs.is_periodic(),
        }),
        R::OffsetCurve(_) => return Err(Error::Unsupported("offset curve".to_string())),
    })
}

fn surface_data_to_wit(data: &ferrocad_geom::SurfaceData) -> wit::SurfaceData {
    use ferrocad_geom::SurfaceData as R;
    match data {
        R::Plane {
            origin,
            x_dir,
            y_dir,
            normal,
        } => wit::SurfaceData::Plane(wit::PlaneData {
            origin: to_vector(*origin),
            x_dir: to_vector(*x_dir),
            y_dir: to_vector(*y_dir),
            normal: to_vector(*normal),
        }),
        R::Cylinder {
            origin,
            axis,
            x_dir,
            radius,
            direct,
        } => wit::SurfaceData::Cylinder(wit::CylinderData {
            origin: to_vector(*origin),
            axis: to_vector(*axis),
            x_dir: to_vector(*x_dir),
            radius: *radius,
            direct: *direct,
        }),
        R::Sphere {
            center,
            axis,
            x_dir,
            radius,
            direct,
        } => wit::SurfaceData::Sphere(wit::SphereData {
            center: to_vector(*center),
            axis: to_vector(*axis),
            x_dir: to_vector(*x_dir),
            radius: *radius,
            direct: *direct,
        }),
        R::Cone {
            origin,
            axis,
            x_dir,
            radius,
            semi_angle,
            direct,
        } => wit::SurfaceData::Cone(wit::ConeData {
            origin: to_vector(*origin),
            axis: to_vector(*axis),
            x_dir: to_vector(*x_dir),
            radius: *radius,
            semi_angle: *semi_angle,
            direct: *direct,
        }),
        R::Torus {
            center,
            axis,
            x_dir,
            major_radius,
            minor_radius,
            direct,
        } => wit::SurfaceData::Torus(wit::TorusData {
            center: to_vector(*center),
            axis: to_vector(*axis),
            x_dir: to_vector(*x_dir),
            major_radius: *major_radius,
            minor_radius: *minor_radius,
            direct: *direct,
        }),
        R::Other { type_id } => wit::SurfaceData::Other(wit::OtherSurface {
            type_id: type_id.clone(),
        }),
    }
}

fn surface_spec_from_wit(spec: wit::SurfaceSpec) -> ferrocad_geom::SurfaceSpec {
    use ferrocad_geom::SurfaceSpec as R;
    match spec {
        wit::SurfaceSpec::Plane(s) => R::Plane {
            origin: to_wit_vec3(s.origin),
            normal: to_wit_vec3(s.normal),
            x_dir: to_wit_vec3(s.x_dir),
            direct: s.direct,
        },
        wit::SurfaceSpec::Cylinder(s) => R::Cylinder {
            origin: to_wit_vec3(s.origin),
            axis: to_wit_vec3(s.axis),
            x_dir: to_wit_vec3(s.x_dir),
            radius: s.radius,
            direct: s.direct,
        },
        wit::SurfaceSpec::Cone(s) => R::Cone {
            origin: to_wit_vec3(s.origin),
            axis: to_wit_vec3(s.axis),
            x_dir: to_wit_vec3(s.x_dir),
            radius: s.radius,
            semi_angle: s.semi_angle,
            direct: s.direct,
        },
        wit::SurfaceSpec::Sphere(s) => R::Sphere {
            center: to_wit_vec3(s.center),
            axis: to_wit_vec3(s.axis),
            x_dir: to_wit_vec3(s.x_dir),
            radius: s.radius,
            direct: s.direct,
        },
        wit::SurfaceSpec::Torus(s) => R::Torus {
            center: to_wit_vec3(s.center),
            axis: to_wit_vec3(s.axis),
            x_dir: to_wit_vec3(s.x_dir),
            major_radius: s.major_radius,
            minor_radius: s.minor_radius,
            direct: s.direct,
        },
    }
}

fn pcurve_to_wit(data: &ferrocad_geom::Bspline2dData) -> wit::PcurveData {
    wit::PcurveData {
        degree: data.degree,
        periodic: data.periodic,
        rational: data.rational,
        poles: data
            .poles
            .iter()
            .map(|(u, v)| Uv { u: *u, v: *v })
            .collect(),
        weights: data.weights.clone(),
        knots: data.knots.clone(),
        multiplicities: data.multiplicities.clone(),
        first_parameter: data.first_parameter,
        last_parameter: data.last_parameter,
    }
}

fn bspline_surface_data_to_wit(
    data: &ferrocad_geom::BsplineSurfaceData,
) -> wit::BsplineSurfaceData {
    wit::BsplineSurfaceData {
        u_knots: data.u_knots.clone(),
        v_knots: data.v_knots.clone(),
        u_bounds: wit::ParameterRange {
            first: data.u_bounds.0,
            last: data.u_bounds.1,
        },
        v_bounds: wit::ParameterRange {
            first: data.v_bounds.0,
            last: data.v_bounds.1,
        },
    }
}

fn nurbs_curve_to_wit(curve: &ferrocad_curves::NurbsCurve) -> wit::NurbsCurve {
    wit::NurbsCurve {
        degree: curve.degree(),
        knots: curve.knots().to_vec(),
        mults: curve.mults().to_vec(),
        poles: curve.poles().iter().map(|pole| to_vector(*pole)).collect(),
        weights: curve.weights().to_vec(),
        periodic: curve.is_periodic(),
    }
}

fn nurbs_curve_from_wit(curve: wit::NurbsCurve) -> Result<ferrocad_curves::NurbsCurve, Error> {
    let poles = curve.poles.into_iter().map(to_wit_vec3).collect();
    if curve.periodic {
        ferrocad_curves::NurbsCurve::new_periodic(
            curve.degree,
            curve.knots,
            curve.mults,
            poles,
            curve.weights,
        )
        .map_err(curve_error)
    } else {
        ferrocad_curves::NurbsCurve::new(
            curve.degree,
            curve.knots,
            curve.mults,
            poles,
            curve.weights,
        )
        .map_err(curve_error)
    }
}

fn bspline_edit_from_wit(edit: wit::BsplineEdit) -> ferrocad_geom::BsplineEdit {
    use ferrocad_geom::BsplineEdit as R;
    match edit {
        wit::BsplineEdit::IncreaseDegree(e) => R::IncreaseDegree { degree: e.degree },
        wit::BsplineEdit::IncreaseMultiplicity(e) => R::IncreaseMultiplicity {
            index: e.index,
            multiplicity: e.multiplicity,
        },
        wit::BsplineEdit::IncreaseMultiplicityRange(e) => R::IncreaseMultiplicityRange {
            from_index: e.from_index,
            to_index: e.to_index,
            multiplicity: e.multiplicity,
        },
        wit::BsplineEdit::IncrementMultiplicity(e) => R::IncrementMultiplicity {
            from_index: e.from_index,
            to_index: e.to_index,
            increment: e.increment,
        },
        wit::BsplineEdit::InsertKnots(e) => R::InsertKnots {
            knots: e.knots,
            multiplicities: e.multiplicities,
            tolerance: e.tolerance,
            add: e.add,
        },
        wit::BsplineEdit::SetKnot(e) => R::SetKnot {
            index: e.index,
            value: e.value,
            multiplicity: e.multiplicity,
        },
        wit::BsplineEdit::Segment(e) => R::Segment { u1: e.u1, u2: e.u2 },
        wit::BsplineEdit::RemoveKnot(e) => R::RemoveKnot {
            index: e.index,
            multiplicity: e.multiplicity,
            tolerance: e.tolerance,
        },
        wit::BsplineEdit::SetPeriodicity(e) => R::SetPeriodicity {
            periodic: e.periodic,
        },
    }
}

impl Guest for Component {
    type Shape = ShapeRecord;

    fn make_box(dx: f64, dy: f64, dz: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = backend().make_box(dx, dy, dz).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn load_shape(data: Vec<u8>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = backend()
            .load_shape(&data)
            .ok_or_else(|| invalid(WitInvalidReason::Other, "invalid BRep bytes"))?;
        Ok(arena_insert(shape))
    }

    // BEGIN GENERATED: guest-component (tools/gen_geometry_wit.py)
    fn general_fuse(shapes: Vec<ShapeBorrow<'_>>, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(shapes.len());
        for shape in &shapes {
            input.push(arena_get(shape.get::<ShapeRecord>().id)?);
        }
        let (result, _lineage) =
            GeometryBackend::general_fuse(&backend(), &input, tolerance).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn make_compound(shapes: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(shapes.len());
        for shape in &shapes {
            input.push(arena_get(shape.get::<ShapeRecord>().id)?);
        }
        let result = GeometryBackend::make_compound(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn from_step_bytes(bytes: Vec<u8>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::from_step_bytes(&backend(), &bytes).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn from_brep_string(brep: String) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::from_brep_string(&backend(), &brep).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn from_brep_binary(bytes: Vec<u8>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::from_brep_binary(&backend(), &bytes).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_sphere(radius: f64, center: Vec3) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::make_sphere(&backend(), radius, to_wit_vec3(center))
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_cylinder(
        radius: f64,
        height: f64,
        base: Vec3,
        direction: Vec3,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::make_cylinder(
            &backend(),
            radius,
            height,
            to_wit_vec3(base),
            to_wit_vec3(direction),
        )
        .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_cone(
        radius1: f64,
        radius2: f64,
        height: f64,
        base: Vec3,
        direction: Vec3,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::make_cone(
            &backend(),
            radius1,
            radius2,
            height,
            to_wit_vec3(base),
            to_wit_vec3(direction),
        )
        .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_vertex(point: Vec3) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape =
            GeometryBackend::make_vertex(&backend(), to_wit_vec3(point)).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }
    // END GENERATED: guest-component

    fn make_comp_solid(solids: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(solids.len());
        for solid in &solids {
            input.push(arena_get(solid.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_comp_solid(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_shell_from_wires(wires: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(wires.len());
        for wire in &wires {
            input.push(arena_get(wire.get::<ShapeRecord>().id)?);
        }
        let shape =
            GeometryBackend::make_shell_from_wires(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_faces(wires: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(wires.len());
        for wire in &wires {
            input.push(arena_get(wire.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_faces(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn from_iges_bytes(bytes: Vec<u8>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::from_iges_bytes(&backend(), &bytes).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn null_shape() -> Option<ShapeHandle> {
        ensure_initialised();
        GeometryBackend::null_shape(&backend()).map(arena_insert)
    }

    fn make_edge(curve: WitEdgeCurve) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let curve = edge_curve_from_wit(curve)?;
        let shape = GeometryBackend::make_edge(&backend(), &curve).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_face_on_surface(
        surface: wit::SurfaceSpec,
        wires: Vec<ShapeBorrow<'_>>,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let spec = surface_spec_from_wit(surface);
        let mut input = Vec::with_capacity(wires.len());
        for wire in &wires {
            input.push(arena_get(wire.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_face_on_surface(&backend(), &spec, &input)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_face_on_band(
        surface: wit::SurfaceSpec,
        u1: f64,
        u2: f64,
        v1: f64,
        v2: f64,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let spec = surface_spec_from_wit(surface);
        let shape = GeometryBackend::make_face_on_band(&backend(), &spec, u1, u2, v1, v2)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn bspline_surface_interpolate(rows: Vec<Vec<Vec3>>) -> Result<wit::BsplineSurfaceData, Error> {
        ensure_initialised();
        let rows: Vec<Vec<Vector3>> = rows
            .into_iter()
            .map(|row| row.into_iter().map(to_wit_vec3).collect())
            .collect();
        let data = GeometryBackend::bspline_surface_interpolate(&backend(), &rows)
            .map_err(error_to_wit)?;
        Ok(bspline_surface_data_to_wit(&data))
    }

    fn bspline_edit_curve(
        curve: wit::NurbsCurve,
        edit: wit::BsplineEdit,
    ) -> Result<wit::NurbsCurve, Error> {
        ensure_initialised();
        let curve = nurbs_curve_from_wit(curve)?;
        let edit = bspline_edit_from_wit(edit);
        let edited =
            GeometryBackend::bspline_edit(&backend(), &curve, &edit).map_err(error_to_wit)?;
        Ok(nurbs_curve_to_wit(&edited))
    }

    fn make_wire(edges: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(edges.len());
        for edge in &edges {
            input.push(arena_get(edge.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_wire(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_face(wires: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(wires.len());
        for wire in &wires {
            input.push(arena_get(wire.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_face(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_shell(faces: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(faces.len());
        for face in &faces {
            input.push(arena_get(face.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_shell(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_solid(shell: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shell = arena_get(shell.get::<ShapeRecord>().id)?;
        let shape = GeometryBackend::make_solid(&backend(), &shell).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_filled_face(edges: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(edges.len());
        for edge in &edges {
            input.push(arena_get(edge.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_filled_face(&backend(), &input).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_loft(wires: Vec<ShapeBorrow<'_>>, solid: bool) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let mut input = Vec::with_capacity(wires.len());
        for wire in &wires {
            input.push(arena_get(wire.get::<ShapeRecord>().id)?);
        }
        let shape = GeometryBackend::make_loft(&backend(), &input, solid).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_ruled_surface(
        first: ShapeBorrow<'_>,
        second: ShapeBorrow<'_>,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let first = arena_get(first.get::<ShapeRecord>().id)?;
        let second = arena_get(second.get::<ShapeRecord>().id)?;
        let shape = GeometryBackend::make_ruled_surface(&backend(), &first, &second)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_pipe(
        spine: ShapeBorrow<'_>,
        profile: ShapeBorrow<'_>,
        tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let spine = arena_get(spine.get::<ShapeRecord>().id)?;
        let profile = arena_get(profile.get::<ShapeRecord>().id)?;
        let shape = GeometryBackend::make_pipe(&backend(), &spine, &profile, tolerance)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_bspline_edge(points: Vec<Vec3>, periodic: bool) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let points: Vec<Vector3> = points.into_iter().map(to_wit_vec3).collect();
        let shape = GeometryBackend::make_bspline_edge(&backend(), &points, periodic)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_bspline_poles(
        poles: Vec<Vec3>,
        degree: i32,
        periodic: bool,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let poles: Vec<Vector3> = poles.into_iter().map(to_wit_vec3).collect();
        let shape = GeometryBackend::make_bspline_poles(&backend(), &poles, degree, periodic)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn bspline_surface_face(rows: Vec<Vec<Vec3>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let rows: Vec<Vec<Vector3>> = rows
            .into_iter()
            .map(|row| row.into_iter().map(to_wit_vec3).collect())
            .collect();
        let shape =
            GeometryBackend::bspline_surface_face(&backend(), &rows).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_shape_from_mesh(
        points: Vec<Vec3>,
        facets: Vec<wit::Triangle>,
        tolerance: f64,
        sew: bool,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let points: Vec<Vector3> = points.into_iter().map(to_wit_vec3).collect();
        let facets: Vec<[usize; 3]> = facets
            .into_iter()
            .map(|triangle| {
                [
                    triangle.a as usize,
                    triangle.b as usize,
                    triangle.c as usize,
                ]
            })
            .collect();
        let shape =
            GeometryBackend::make_shape_from_mesh(&backend(), &points, &facets, tolerance, sew)
                .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_helix(
        pitch: f64,
        height: f64,
        radius: f64,
        angle: f64,
        left: bool,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::make_helix(&backend(), pitch, height, radius, angle, left)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn make_thread(pitch: f64, depth: f64, height: f64, radius: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = GeometryBackend::make_thread(&backend(), pitch, depth, height, radius)
            .map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn capabilities() -> CapabilitySet {
        let caps = backend().capabilities();
        let mut supported = Vec::new();
        if caps.contains(ferrocad_geom::Capabilities::BOOLEANS) {
            supported.push("booleans".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::FILLET) {
            supported.push("fillet".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::CHAMFER) {
            supported.push("chamfer".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::TESSELLATION) {
            supported.push("tessellation".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::TOPOLOGY) {
            supported.push("topology".to_string());
        }
        CapabilitySet {
            supported_ops: supported,
        }
    }
}

impl GuestShape for ShapeRecord {
    fn curve_of(&self) -> Result<WitEdgeCurve, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let curve = GeometryBackend::curve_of(&backend(), &shape).map_err(error_to_wit)?;
        edge_curve_to_wit(&curve)
    }

    fn surface_type(&self) -> Option<String> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        GeometryBackend::surface_type(&backend(), &shape).map(|name| name.to_string())
    }

    fn surface_data(&self) -> Option<wit::SurfaceData> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        GeometryBackend::surface_data(&backend(), &shape).map(|data| surface_data_to_wit(&data))
    }

    fn face_curve_on_surface(
        &self,
        edge: ShapeBorrow<'_>,
    ) -> Result<Option<wit::PcurveData>, Error> {
        ensure_initialised();
        let face = arena_get(self.id)?;
        let edge = arena_get(edge.get::<ShapeRecord>().id)?;
        Ok(
            GeometryBackend::face_curve_on_surface(&backend(), &face, &edge)
                .map_err(error_to_wit)?
                .map(|data| pcurve_to_wit(&data)),
        )
    }

    fn make_wires(&self, op: String, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::make_wires(&backend(), &shape, &op, tolerance)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn remove_internal_wires(&self, minimum_area: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let (result, _performed) =
            GeometryBackend::remove_internal_wires(&backend(), &shape, minimum_area)
                .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn reflect_lines(
        &self,
        view: Vec3,
        position: Vec3,
        up: Vec3,
        edge_type: String,
        visible: bool,
        on_shape: bool,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::reflect_lines(
            &backend(),
            &shape,
            to_wit_vec3(view),
            to_wit_vec3(position),
            to_wit_vec3(up),
            &edge_type,
            visible,
            on_shape,
        )
        .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn fillet_variable(
        &self,
        edges: Vec<ShapeBorrow<'_>>,
        start_radii: Vec<f64>,
        end_radii: Vec<f64>,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let mut input = Vec::with_capacity(edges.len());
        for edge in &edges {
            input.push(arena_get(edge.get::<ShapeRecord>().id)?);
        }
        let result =
            GeometryBackend::fillet_variable(&backend(), &shape, &input, &start_radii, &end_radii)
                .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn extrude(&self, vector: Vec3) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::extrude(&backend(), &shape, to_wit_vec3(vector))
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn elements(&self, kind: WitElementKind) -> Result<Vec<String>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend()
            .elements(&shape, to_element_kind(kind))
            .into_iter()
            .map(|element| element.name)
            .collect())
    }

    fn resolve(&self, name: String) -> Result<Option<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().resolve(&shape, &name).map(arena_insert))
    }

    fn sub_shapes(&self, kind: WitElementKind) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend()
            .elements(&shape, to_element_kind(kind))
            .into_iter()
            .map(|element| arena_insert(element.shape))
            .collect())
    }

    fn is_edge_degenerate(&self, edge: String) -> Result<bool, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let sub = backend().resolve(&shape, &edge).ok_or_else(|| {
            invalid(
                WitInvalidReason::UnresolvableElement,
                &format!("no element named {edge}"),
            )
        })?;
        backend().is_degenerate(&sub).map_err(error_to_wit)
    }

    fn fillet(&self, edges: Vec<String>, radius: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let available = backend().elements(&shape, GeomElementKind::Edge);
        let mut references = Vec::with_capacity(edges.len());
        for name in &edges {
            let found = available
                .iter()
                .find(|element| &element.name == name)
                .ok_or_else(|| {
                    invalid(
                        WitInvalidReason::EdgeNotOnShape,
                        &format!("unknown edge {name}"),
                    )
                })?;
            references.push(ferrocad_geom::ElementRef {
                shape: found.shape.clone(),
                name: found.name.clone(),
            });
        }
        let result = backend()
            .fillet(&shape, &references, radius)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn fuse(&self, other: ShapeBorrow<'_>, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        let result = backend().fuse(&a, &b, tolerance).map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn cut(&self, other: ShapeBorrow<'_>, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        let result = backend().cut(&a, &b, tolerance).map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn place(&self, placement: WitPlacement) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = backend()
            .place(&shape, &to_placement(placement)?)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn moved(&self, placement: WitPlacement) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = backend()
            .moved(&shape, &to_placement(placement)?)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn transform_geometry(&self, matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let values: [f64; 16] = matrix
            .m
            .try_into()
            .map_err(|_| invalid(WitInvalidReason::Other, "matrix must have 16 values"))?;
        let result = backend()
            .transform_geometry(&shape, &Matrix4 { m: values }, true)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn bounds(&self) -> Result<Option<Bounds>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().bounds(&shape).map(|(min, max)| Bounds {
            min: to_vector(min),
            max: to_vector(max),
        }))
    }

    fn mass_properties(&self) -> Result<Option<MassProperties>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend()
            .mass_properties(&shape)
            .map(|mass| MassProperties {
                volume: mass.volume,
                area: mass.area,
                length: mass.length,
                center: to_vector(mass.center_of_mass),
            }))
    }

    fn shape_tolerance(&self) -> Result<f64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        backend().shape_tolerance(&shape).map_err(error_to_wit)
    }

    fn center_of_mass(&self) -> Result<Option<Vec3>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().center_of_mass(&shape).map(to_vector))
    }

    // BEGIN GENERATED: guest-shape (tools/gen_geometry_wit.py)
    fn static_moments(&self) -> Result<Option<Vec3>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::static_moments(&backend(), &shape).map(vec3_from_array))
    }

    fn inertia_matrix(&self) -> Result<Option<Mat4x4>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::inertia_matrix(&backend(), &shape).map(|matrix| mat4_to_wit(&matrix)))
    }

    fn principal_properties(&self) -> Result<Option<WitPrincipalProperties>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::principal_properties(&backend(), &shape)
            .map(|properties| principal_to_wit(&properties)))
    }

    fn shape_type(&self) -> Option<ShapeType> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        GeometryBackend::shape_type(&backend(), &shape).and_then(|value| {
            Some(match value {
                "Compound" => ShapeType::Compound,
                "CompSolid" => ShapeType::CompSolid,
                "Solid" => ShapeType::Solid,
                "Shell" => ShapeType::Shell,
                "Face" => ShapeType::Face,
                "Wire" => ShapeType::Wire,
                "Edge" => ShapeType::Edge,
                "Vertex" => ShapeType::Vertex,
                "Shape" => ShapeType::Shape,
                _ => return None,
            })
        })
    }

    fn orientation(&self) -> Option<Orientation> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        GeometryBackend::orientation(&backend(), &shape).and_then(|value| {
            Some(match value {
                "Forward" => Orientation::Forward,
                "Reversed" => Orientation::Reversed,
                "Internal" => Orientation::Internal,
                "External" => Orientation::External,
                _ => return None,
            })
        })
    }

    fn relocate(&self, placement: WitPlacement) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::relocate(&backend(), &shape, &to_placement(placement)?)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn transform(&self, matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let values: [f64; 16] = matrix
            .m
            .try_into()
            .map_err(|_| invalid(WitInvalidReason::Other, "matrix must have 16 values"))?;
        let result = GeometryBackend::transform(&backend(), &shape, &Matrix4 { m: values })
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn general_transform(&self, matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let values: [f64; 16] = matrix
            .m
            .try_into()
            .map_err(|_| invalid(WitInvalidReason::Other, "matrix must have 16 values"))?;
        let result = GeometryBackend::general_transform(&backend(), &shape, &Matrix4 { m: values })
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn sew(&self, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::sew(&backend(), &shape, tolerance).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn reversed(&self) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::reversed(&backend(), &shape).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn edge_first_vertex(&self) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result =
            GeometryBackend::edge_first_vertex(&backend(), &shape).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn edge_last_vertex(&self) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::edge_last_vertex(&backend(), &shape).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn outer_wire(&self) -> Result<Option<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::outer_wire(&backend(), &shape).map(arena_insert))
    }

    fn clean(&self) -> Result<Option<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::clean(&backend(), &shape).map(arena_insert))
    }

    fn refine(&self) -> Result<Option<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::refine(&backend(), &shape).map(|result| arena_insert(result.shape)))
    }

    fn children(&self) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::children(&backend(), &shape)
            .into_iter()
            .map(arena_insert)
            .collect())
    }

    fn sub_shapes_of_type(&self, kind: String) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(
            GeometryBackend::sub_shapes_of_type(&backend(), &shape, &kind)
                .into_iter()
                .map(arena_insert)
                .collect(),
        )
    }

    fn vertex_point(&self) -> Result<Option<Vec3>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::vertex_point(&backend(), &shape).map(to_vector))
    }

    fn line_direction(&self) -> Result<Option<Vec3>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::line_direction(&backend(), &shape).map(to_vector))
    }

    fn planar_normal(&self) -> Result<Option<Vec3>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(GeometryBackend::planar_normal(&backend(), &shape).map(to_vector))
    }

    fn optimal_bounds(
        &self,
        use_triangulation: bool,
        use_tolerance: bool,
    ) -> Result<Option<Bounds>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(
            GeometryBackend::optimal_bounds(&backend(), &shape, use_triangulation, use_tolerance)
                .map(|(min, max)| Bounds {
                    min: to_vector(min),
                    max: to_vector(max),
                }),
        )
    }

    fn edge_parameter_range(&self) -> Result<ParameterRange, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::edge_parameter_range(&backend(), &shape).map_err(error_to_wit)?;
        Ok(ParameterRange {
            first: value.0,
            last: value.1,
        })
    }

    fn face_parameter_range(&self) -> Result<ParameterBounds, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::face_parameter_range(&backend(), &shape).map_err(error_to_wit)?;
        Ok(ParameterBounds {
            u0: value.0,
            u1: value.1,
            v0: value.2,
            v1: value.3,
        })
    }

    fn surface_bounds(&self) -> Result<ParameterBounds, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::surface_bounds(&backend(), &shape).map_err(error_to_wit)?;
        Ok(ParameterBounds {
            u0: value.0,
            u1: value.1,
            v0: value.2,
            v1: value.3,
        })
    }

    fn surface_periodicity(&self) -> Result<SurfacePeriodicity, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::surface_periodicity(&backend(), &shape).map_err(error_to_wit)?;
        Ok(SurfacePeriodicity {
            u_periodic: value.0,
            v_periodic: value.1,
            u_period: value.2,
            v_period: value.3,
        })
    }

    fn face_is_part_of_domain(&self, u: f64, v: f64) -> Result<bool, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::face_is_part_of_domain(&backend(), &shape, u, v)
            .map_err(error_to_wit)?;
        Ok(value)
    }

    fn edge_value_at(&self, t: f64) -> Result<Vec3, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::edge_value_at(&backend(), &shape, t).map_err(error_to_wit)?;
        Ok(to_vector(value))
    }

    fn edge_derivative_at(&self, t: f64, order: i32) -> Result<Vec3, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::edge_derivative_at(&backend(), &shape, t, order)
            .map_err(error_to_wit)?;
        Ok(to_vector(value))
    }

    fn edge_curvature_at(&self, t: f64) -> Result<f64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::edge_curvature_at(&backend(), &shape, t).map_err(error_to_wit)?;
        Ok(value)
    }

    fn edge_parameter_by_length(&self, length: f64, tolerance: f64) -> Result<f64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::edge_parameter_by_length(&backend(), &shape, length, tolerance)
                .map_err(error_to_wit)?;
        Ok(value)
    }

    fn edge_discretize(
        &self,
        mode: i32,
        value: f64,
        curvature: f64,
        minimum: i32,
        first: f64,
        last: f64,
    ) -> Result<Vec<Vec3>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::edge_discretize(
            &backend(),
            &shape,
            mode,
            value,
            curvature,
            minimum,
            first,
            last,
        )
        .map_err(error_to_wit)?;
        Ok(value.into_iter().map(to_vector).collect())
    }

    fn face_value_at(&self, u: f64, v: f64) -> Result<Vec3, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::face_value_at(&backend(), &shape, u, v).map_err(error_to_wit)?;
        Ok(to_vector(value))
    }

    fn face_curvature_at(&self, u: f64, v: f64) -> Result<MinMax, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::face_curvature_at(&backend(), &shape, u, v).map_err(error_to_wit)?;
        Ok(MinMax {
            min: value.0,
            max: value.1,
        })
    }

    fn face_derivative_at(&self, u: f64, v: f64, order: i32) -> Result<Derivatives, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::face_derivative_at(&backend(), &shape, u, v, order)
            .map_err(error_to_wit)?;
        Ok(Derivatives {
            du: to_vector(value.0),
            dv: to_vector(value.1),
        })
    }

    fn face_uv_nodes(&self) -> Result<Vec<Uv>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::face_uv_nodes(&backend(), &shape).map_err(error_to_wit)?;
        Ok(value.into_iter().map(|(u, v)| Uv { u, v }).collect())
    }

    fn surface_normal(&self, u: f64, v: f64) -> Result<Vec3, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::surface_normal(&backend(), &shape, u, v).map_err(error_to_wit)?;
        Ok(to_vector(value))
    }

    fn surface_parameter(&self, point: Vec3) -> Result<Uv, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::surface_parameter(&backend(), &shape, to_wit_vec3(point))
            .map_err(error_to_wit)?;
        Ok(Uv {
            u: value.0,
            v: value.1,
        })
    }

    fn surface_curvature(&self, u: f64, v: f64) -> Result<MinMax, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::surface_curvature(&backend(), &shape, u, v).map_err(error_to_wit)?;
        Ok(MinMax {
            min: value.0,
            max: value.1,
        })
    }

    fn global_tolerance(&self, mode: i32) -> Result<f64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::global_tolerance(&backend(), &shape, mode).map_err(error_to_wit)?;
        Ok(value)
    }

    fn is_closed(&self) -> Result<bool, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::is_closed(&backend(), &shape).map_err(error_to_wit)?;
        Ok(value)
    }

    fn is_equal(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        GeometryBackend::is_equal(&backend(), &a, &b).map_err(error_to_wit)
    }

    fn is_partner(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        GeometryBackend::is_partner(&backend(), &a, &b).map_err(error_to_wit)
    }

    fn dist_to_shape(&self, other: ShapeBorrow<'_>) -> Result<ShapeDistance, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        GeometryBackend::dist_to_shape(&backend(), &a, &b)
            .map_err(error_to_wit)
            .map(|distance| ShapeDistance {
                distance: distance.distance,
                first: to_vector(distance.first),
                second: to_vector(distance.second),
            })
    }

    fn to_nurbs(&self) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::to_nurbs(&backend(), &shape).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn complement(&self) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::complement(&backend(), &shape).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn shell_free_edges(&self) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::shell_free_edges(&backend(), &shape).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn face_validate(&self) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::face_validate(&backend(), &shape).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn fix_shape(
        &self,
        precision: f64,
        min_tolerance: f64,
        max_tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result =
            GeometryBackend::fix_shape(&backend(), &shape, precision, min_tolerance, max_tolerance)
                .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn connect_edges_to_wires(&self, shared: bool, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::connect_edges_to_wires(&backend(), &shape, shared, tolerance)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn split_edge(&self, parameters: Vec<f64>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result =
            GeometryBackend::split_edge(&backend(), &shape, &parameters).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn with_orientation(&self, orientation: String) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::with_orientation(&backend(), &shape, &orientation)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn section(&self, other: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        let result = GeometryBackend::section(&backend(), &a, &b).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn slice(&self, direction: Vec3, distance: f64) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::slice(&backend(), &shape, to_wit_vec3(direction), distance)
            .map_err(error_to_wit)?;
        Ok(value.into_iter().map(arena_insert).collect())
    }

    fn is_seam(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        GeometryBackend::is_seam(&backend(), &a, &b).map_err(error_to_wit)
    }

    fn is_inside(&self, point: Vec3, tolerance: f64, check_face: bool) -> Result<bool, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::is_inside(
            &backend(),
            &shape,
            to_wit_vec3(point),
            tolerance,
            check_face,
        )
        .map_err(error_to_wit)?;
        Ok(value)
    }

    fn face_normal_at(&self, u: f64, v: f64) -> Result<Vec3, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::face_normal_at(&backend(), &shape, u, v).map_err(error_to_wit)?;
        Ok(to_vector(value))
    }

    fn brep_string(&self) -> Result<String, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::brep_string(&backend(), &shape).map_err(error_to_wit)?;
        Ok(value)
    }

    fn dump_string(&self) -> Result<String, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::dump_string(&backend(), &shape).map_err(error_to_wit)?;
        Ok(value)
    }

    fn brep_binary(&self) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::brep_binary(&backend(), &shape).map_err(error_to_wit)?;
        Ok(value)
    }

    fn step_bytes(&self) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::step_bytes(&backend(), &shape).map_err(error_to_wit)?;
        Ok(value)
    }

    fn iges_bytes(&self) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::iges_bytes(&backend(), &shape).map_err(error_to_wit)?;
        Ok(value)
    }

    fn stl_bytes(&self, deflection: f64) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::stl_bytes(&backend(), &shape, deflection).map_err(error_to_wit)?;
        Ok(value)
    }

    fn tolerance_in(
        &self,
        minimum: f64,
        maximum: f64,
        kind: WitToleranceKind,
    ) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value = GeometryBackend::tolerance_in(
            &backend(),
            &shape,
            minimum,
            maximum,
            to_tolerance_kind(kind),
        )
        .map_err(error_to_wit)?;
        Ok(value.into_iter().map(arena_insert).collect())
    }

    fn tolerance_over(
        &self,
        value: f64,
        kind: WitToleranceKind,
    ) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::tolerance_over(&backend(), &shape, value, to_tolerance_kind(kind))
                .map_err(error_to_wit)?;
        Ok(value.into_iter().map(arena_insert).collect())
    }

    fn child_shapes_of_type(
        &self,
        kind: String,
        avoid: Option<String>,
    ) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let value =
            GeometryBackend::child_shapes_of_type(&backend(), &shape, &kind, avoid.as_deref())
                .map_err(error_to_wit)?;
        Ok(value.into_iter().map(arena_insert).collect())
    }

    fn common(&self, other: ShapeBorrow<'_>, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        let result =
            GeometryBackend::common(&backend(), &a, &b, tolerance).map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn chamfer(&self, edges: Vec<String>, d1: f64, d2: Option<f64>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let available = backend().elements(&shape, GeomElementKind::Edge);
        let mut references = Vec::with_capacity(edges.len());
        for name in &edges {
            let found = available
                .iter()
                .find(|element| &element.name == name)
                .ok_or_else(|| {
                    invalid(
                        WitInvalidReason::EdgeNotOnShape,
                        &format!("unknown edge {name}"),
                    )
                })?;
            references.push(ferrocad_geom::ElementRef {
                shape: found.shape.clone(),
                name: found.name.clone(),
            });
        }
        let result = GeometryBackend::chamfer(&backend(), &shape, &references, d1, d2)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn revolve(&self, center: Vec3, axis: Vec3, angle: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::revolve(
            &backend(),
            &shape,
            to_wit_vec3(center),
            to_wit_vec3(axis),
            angle,
        )
        .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn ancestors(&self, element: String, kind: WitElementKind) -> Result<Vec<String>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let resolved = backend().resolve(&shape, &element).ok_or_else(|| {
            invalid(
                WitInvalidReason::UnresolvableElement,
                &format!("no element named {element}"),
            )
        })?;
        let reference = ferrocad_geom::ElementRef {
            shape: resolved,
            name: element,
        };
        Ok(backend()
            .ancestors(&shape, &reference, to_element_kind(kind))
            .into_iter()
            .map(|element| element.name)
            .collect())
    }

    fn continuity(&self, a: String, b: String) -> Option<WitContinuity> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        let first = backend().resolve(&shape, &a)?;
        let second = backend().resolve(&shape, &b)?;
        let first = ferrocad_geom::ElementRef {
            shape: first,
            name: a,
        };
        let second = ferrocad_geom::ElementRef {
            shape: second,
            name: b,
        };
        GeometryBackend::continuity(&backend(), &shape, &first, &second).map(to_wit_continuity)
    }
    // END GENERATED: guest-shape

    fn make_thickness(
        &self,
        closing_faces: Vec<ShapeBorrow<'_>>,
        thickness: f64,
        tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let mut input = Vec::with_capacity(closing_faces.len());
        for face in &closing_faces {
            input.push(arena_get(face.get::<ShapeRecord>().id)?);
        }
        let result =
            GeometryBackend::make_thickness(&backend(), &shape, &input, thickness, tolerance)
                .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn make_offset(&self, distance: f64, join: i32) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = GeometryBackend::make_offset(&backend(), &shape, distance, join)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn add_wire_to_face(&self, wire: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let face = arena_get(self.id)?;
        let wire = arena_get(wire.get::<ShapeRecord>().id)?;
        let result =
            GeometryBackend::add_wire_to_face(&backend(), &face, &wire).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn defeature(&self, faces: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let mut input = Vec::with_capacity(faces.len());
        for face in &faces {
            input.push(arena_get(face.get::<ShapeRecord>().id)?);
        }
        let result =
            GeometryBackend::defeature(&backend(), &shape, &input).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn project(&self, tools: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let mut input = Vec::with_capacity(tools.len());
        for tool in &tools {
            input.push(arena_get(tool.get::<ShapeRecord>().id)?);
        }
        let result = GeometryBackend::project(&backend(), &shape, &input).map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn project_shape(
        &self,
        tool: ShapeBorrow<'_>,
        direction: Vec3,
        parallel: bool,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let target = arena_get(self.id)?;
        let tool = arena_get(tool.get::<ShapeRecord>().id)?;
        let result = GeometryBackend::project_shape(
            &backend(),
            &target,
            &tool,
            to_wit_vec3(direction),
            parallel,
        )
        .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn make_evolved(
        &self,
        profile: ShapeBorrow<'_>,
        join: i32,
        axe_profile: bool,
        solid: bool,
        profile_on_spine: bool,
        tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let spine = arena_get(self.id)?;
        let profile = arena_get(profile.get::<ShapeRecord>().id)?;
        let result = GeometryBackend::make_evolved(
            &backend(),
            &spine,
            &profile,
            join,
            axe_profile,
            solid,
            profile_on_spine,
            tolerance,
        )
        .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn fix_tolerance(&self, value: f64, kind: WitToleranceKind) -> Result<(), Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        GeometryBackend::fix_tolerance(&backend(), &shape, value, to_tolerance_kind(kind))
            .map_err(error_to_wit)
    }

    fn limit_tolerance(&self, tmin: f64, tmax: f64, kind: WitToleranceKind) -> Result<bool, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        GeometryBackend::limit_tolerance(&backend(), &shape, tmin, tmax, to_tolerance_kind(kind))
            .map_err(error_to_wit)
    }

    fn edge_center_of_curvature_at(&self, t: f64) -> Result<Vec3, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let center = GeometryBackend::edge_center_of_curvature_at(&backend(), &shape, t)
            .map_err(error_to_wit)?;
        Ok(to_vector(center))
    }

    fn shape_hash(&self) -> Result<u64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        backend().shape_hash(&shape).map_err(error_to_wit)
    }

    fn is_valid(&self) -> bool {
        ensure_initialised();
        match arena_get(self.id) {
            Ok(shape) => backend().is_valid(&shape),
            Err(_) => false,
        }
    }

    fn element_kind(&self) -> Option<WitElementKind> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        backend().element_kind(&shape).map(from_element_kind)
    }

    fn count_sub_shapes(&self, kind: String) -> Result<u64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let count = backend()
            .count_sub_shapes(&shape, &kind)
            .map_err(error_to_wit)?;
        Ok(count as u64)
    }

    fn tessellate_binary(&self, options: WitTessellationOptions) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let options = GeomTessellationOptions {
            linear_deflection: options.linear,
            angular_deflection: options.angular,
            relative: options.relative,
        };
        let mesh = backend()
            .tessellate(&shape, &options)
            .map_err(error_to_wit)?;
        Ok(ferrocad_geom::encode_tessellation(&mesh))
    }

    fn save_shape(&self) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let bytes = backend().save_shape(&shape);
        if bytes.is_empty() {
            return Err(Error::Kernel(KernelError {
                operation: "save_shape".to_string(),
                message: "the kernel produced no BRep bytes".to_string(),
            }));
        }
        Ok(bytes)
    }
}

export!(Component);
