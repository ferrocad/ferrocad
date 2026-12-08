//! The fast geometry fixture guest.
//!
//! It implements the canonical `ferrocad:geometry` world with fake shapes: no
//! OCCT, no real geometry, just enough behaviour to exercise the generic host's
//! trait wiring, capability masking, cheap queries, fanout and unsupported-op
//! defaults in milliseconds.
//!
//! The fixture's `make_box(dx, …)` treats `dx` as the number of faces, so the
//! fanout bench can sweep cardinalities without a second WIT. Edges stay at one
//! so the existing contract tests are unaffected.

wit_bindgen::generate!({
    path: "../../../../ferrocad_geom_wit/wit",
    world: "geometry-kernel",
});

use std::sync::atomic::{AtomicU32, Ordering};

use ferrocad_geom::{Tessellation, encode_tessellation};

use self::exports::ferrocad::geometry::backend::{
    Guest, GuestShape, Shape as ShapeHandle, ShapeBorrow,
};
use self::exports::ferrocad::geometry::types::{
    Bounds, BsplineEdit, BsplineSurfaceData, CapabilitySet, Continuity, Derivatives, EdgeCurve,
    ElementKind, Error, InvalidError, InvalidReason, Line, MassProperties, Mat4x4, MinMax,
    NurbsCurve, Orientation, ParameterBounds, ParameterRange, PcurveData, Placement, PlaneData,
    PrincipalProperties as WitPrincipalProperties, ShapeDistance, ShapeType, SurfaceData,
    SurfacePeriodicity, SurfaceSpec, TessellationOptions, ToleranceKind as WitToleranceKind,
    Triangle, Uv, Vec3,
};

struct Component;

static NEXT: AtomicU32 = AtomicU32::new(1);
/// Live fake shapes in this instance. The destructor decrements it, so the host
/// can prove `resource_drop` ran (the count is appended to `save_shape`).
static LIVE: AtomicU32 = AtomicU32::new(0);

struct FakeShape {
    id: u32,
    faces: u32,
}

impl Drop for FakeShape {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn new_shape(faces: u32) -> ShapeHandle {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    LIVE.fetch_add(1, Ordering::Relaxed);
    ShapeHandle::new(FakeShape { id, faces })
}

fn invalid(message: &str) -> Error {
    Error::Invalid(InvalidError {
        reason: InvalidReason::Other,
        message: message.to_string(),
    })
}

fn face_name(index: u32) -> String {
    format!("Face{index}")
}

fn face_index(name: &str) -> Option<u32> {
    name.strip_prefix("Face")?.parse().ok()
}

impl Guest for Component {
    type Shape = FakeShape;

    fn make_box(dx: f64, _dy: f64, _dz: f64) -> Result<ShapeHandle, Error> {
        if dx == 999.0 {
            // A bounded spin for the cancel test: long enough for the host's
            // epoch deadline to interrupt it, short enough that a broken cancel
            // fails the assertion instead of hanging.
            let mut spin = 0u64;
            for _ in 0..5_000_000_000u64 {
                spin = std::hint::black_box(spin.wrapping_add(1));
            }
            let _ = spin;
        }
        Ok(new_shape(dx.max(0.0) as u32))
    }

    fn load_shape(data: Vec<u8>) -> Result<ShapeHandle, Error> {
        if data.as_slice() == [0xffu8] {
            panic!("fixture trap");
        }
        if data.as_slice() == [1u8, 2, 3] {
            Ok(new_shape(0))
        } else {
            Err(invalid("the fixture only accepts its own save bytes"))
        }
    }

    // BEGIN GENERATED: fixture-component (tools/gen_geometry_wit.py)
    fn general_fuse(_shapes: Vec<ShapeBorrow<'_>>, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_compound(_shapes: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn from_step_bytes(_bytes: Vec<u8>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn from_brep_string(_brep: String) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn from_brep_binary(_bytes: Vec<u8>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_sphere(_radius: f64, _center: Vec3) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_cylinder(
        _radius: f64,
        _height: f64,
        _base: Vec3,
        _direction: Vec3,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_cone(
        _radius1: f64,
        _radius2: f64,
        _height: f64,
        _base: Vec3,
        _direction: Vec3,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_vertex(_point: Vec3) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }
    // END GENERATED: fixture-component

    fn make_comp_solid(_solids: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_shell_from_wires(_wires: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_faces(_wires: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn from_iges_bytes(_bytes: Vec<u8>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn null_shape() -> Option<ShapeHandle> {
        Some(new_shape(0))
    }

    fn make_edge(_curve: EdgeCurve) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_face_on_surface(
        _surface: SurfaceSpec,
        _wires: Vec<ShapeBorrow<'_>>,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_face_on_band(
        _surface: SurfaceSpec,
        _u1: f64,
        _u2: f64,
        _v1: f64,
        _v2: f64,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn bspline_surface_interpolate(_rows: Vec<Vec<Vec3>>) -> Result<BsplineSurfaceData, Error> {
        Ok(BsplineSurfaceData {
            u_knots: vec![0.0, 1.0],
            v_knots: vec![0.0, 1.0],
            u_bounds: ParameterRange {
                first: 0.0,
                last: 1.0,
            },
            v_bounds: ParameterRange {
                first: 0.0,
                last: 1.0,
            },
        })
    }

    fn bspline_edit_curve(curve: NurbsCurve, _edit: BsplineEdit) -> Result<NurbsCurve, Error> {
        Ok(curve)
    }

    fn make_wire(_edges: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_face(_wires: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_shell(_faces: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_filled_face(_edges: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_solid(_shell: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_loft(_wires: Vec<ShapeBorrow<'_>>, _solid: bool) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_ruled_surface(
        _first: ShapeBorrow<'_>,
        _second: ShapeBorrow<'_>,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_pipe(
        _spine: ShapeBorrow<'_>,
        _profile: ShapeBorrow<'_>,
        _tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_bspline_edge(_points: Vec<Vec3>, _periodic: bool) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_bspline_poles(
        _poles: Vec<Vec3>,
        _degree: i32,
        _periodic: bool,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn bspline_surface_face(_rows: Vec<Vec<Vec3>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_shape_from_mesh(
        _points: Vec<Vec3>,
        _facets: Vec<Triangle>,
        _tolerance: f64,
        _sew: bool,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_helix(
        _pitch: f64,
        _height: f64,
        _radius: f64,
        _angle: f64,
        _left: bool,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_thread(
        _pitch: f64,
        _depth: f64,
        _height: f64,
        _radius: f64,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn capabilities() -> CapabilitySet {
        CapabilitySet {
            supported_ops: ["booleans", "fillet", "chamfer", "tessellation", "topology"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        }
    }
}

impl GuestShape for FakeShape {
    fn curve_of(&self) -> Result<EdgeCurve, Error> {
        Ok(EdgeCurve::Line(Line {
            origin: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            direction: Vec3 {
                x: 1.0,
                y: 0.0,
                z: 0.0,
            },
        }))
    }

    fn surface_type(&self) -> Option<String> {
        Some("Part::GeomPlane".to_string())
    }

    fn surface_data(&self) -> Option<SurfaceData> {
        Some(SurfaceData::Plane(PlaneData {
            origin: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            x_dir: Vec3 {
                x: 1.0,
                y: 0.0,
                z: 0.0,
            },
            y_dir: Vec3 {
                x: 0.0,
                y: 1.0,
                z: 0.0,
            },
            normal: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 1.0,
            },
        }))
    }

    fn face_curve_on_surface(&self, _edge: ShapeBorrow<'_>) -> Result<Option<PcurveData>, Error> {
        Ok(None)
    }

    fn make_wires(&self, _op: String, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn remove_internal_wires(&self, _minimum_area: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn reflect_lines(
        &self,
        _view: Vec3,
        _position: Vec3,
        _up: Vec3,
        _edge_type: String,
        _visible: bool,
        _on_shape: bool,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn fillet_variable(
        &self,
        _edges: Vec<ShapeBorrow<'_>>,
        _start_radii: Vec<f64>,
        _end_radii: Vec<f64>,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn extrude(&self, _vector: Vec3) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn elements(&self, kind: ElementKind) -> Result<Vec<String>, Error> {
        Ok(match kind {
            ElementKind::Edge => vec!["Edge1".to_string()],
            ElementKind::Face => (1..=self.faces).map(face_name).collect(),
            _ => Vec::new(),
        })
    }

    fn sub_shapes(&self, kind: ElementKind) -> Result<Vec<ShapeHandle>, Error> {
        Ok(match kind {
            ElementKind::Edge => vec![new_shape(0)],
            ElementKind::Face => (0..self.faces).map(|_| new_shape(0)).collect(),
            _ => Vec::new(),
        })
    }

    fn resolve(&self, name: String) -> Result<Option<ShapeHandle>, Error> {
        let known = name == "Edge1"
            || face_index(&name).is_some_and(|index| index >= 1 && index <= self.faces);
        Ok(known.then(|| new_shape(0)))
    }

    fn is_edge_degenerate(&self, _edge: String) -> Result<bool, Error> {
        Ok(false)
    }

    fn fillet(&self, _edges: Vec<String>, _radius: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn fuse(&self, _other: ShapeBorrow<'_>, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn cut(&self, _other: ShapeBorrow<'_>, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn place(&self, _placement: Placement) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn moved(&self, _placement: Placement) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn transform_geometry(&self, _matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn bounds(&self) -> Result<Option<Bounds>, Error> {
        Ok(Some(Bounds {
            min: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            max: Vec3 {
                x: 2.0,
                y: 3.0,
                z: 4.0,
            },
        }))
    }

    fn mass_properties(&self) -> Result<Option<MassProperties>, Error> {
        Ok(Some(MassProperties {
            volume: 24.0,
            area: 52.0,
            length: 0.0,
            center: Vec3 {
                x: 1.0,
                y: 1.5,
                z: 2.0,
            },
        }))
    }

    fn shape_tolerance(&self) -> Result<f64, Error> {
        Ok(1.0e-7)
    }

    fn center_of_mass(&self) -> Result<Option<Vec3>, Error> {
        // The fixture's mass properties report this centre; keep the two in step.
        Ok(Some(Vec3 {
            x: 1.0,
            y: 1.5,
            z: 2.0,
        }))
    }

    // BEGIN GENERATED: fixture-shape (tools/gen_geometry_wit.py)
    fn static_moments(&self) -> Result<Option<Vec3>, Error> {
        Ok(None)
    }

    fn inertia_matrix(&self) -> Result<Option<Mat4x4>, Error> {
        Ok(None)
    }

    fn principal_properties(&self) -> Result<Option<WitPrincipalProperties>, Error> {
        Ok(None)
    }

    fn shape_type(&self) -> Option<ShapeType> {
        None
    }

    fn orientation(&self) -> Option<Orientation> {
        None
    }

    fn relocate(&self, _placement: Placement) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn transform(&self, _matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn general_transform(&self, _matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn sew(&self, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn reversed(&self) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn edge_first_vertex(&self) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn edge_last_vertex(&self) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn outer_wire(&self) -> Result<Option<ShapeHandle>, Error> {
        Ok(None)
    }

    fn clean(&self) -> Result<Option<ShapeHandle>, Error> {
        Ok(None)
    }

    fn refine(&self) -> Result<Option<ShapeHandle>, Error> {
        Ok(None)
    }

    fn children(&self) -> Result<Vec<ShapeHandle>, Error> {
        Ok(Vec::new())
    }

    fn sub_shapes_of_type(&self, _kind: String) -> Result<Vec<ShapeHandle>, Error> {
        Ok(Vec::new())
    }

    fn vertex_point(&self) -> Result<Option<Vec3>, Error> {
        Ok(None)
    }

    fn line_direction(&self) -> Result<Option<Vec3>, Error> {
        Ok(None)
    }

    fn planar_normal(&self) -> Result<Option<Vec3>, Error> {
        Ok(None)
    }

    fn optimal_bounds(
        &self,
        _use_triangulation: bool,
        _use_tolerance: bool,
    ) -> Result<Option<Bounds>, Error> {
        Ok(None)
    }

    fn edge_parameter_range(&self) -> Result<ParameterRange, Error> {
        Ok(ParameterRange {
            first: 0.0,
            last: 1.0,
        })
    }

    fn face_parameter_range(&self) -> Result<ParameterBounds, Error> {
        Ok(ParameterBounds {
            u0: 0.0,
            u1: 1.0,
            v0: 0.0,
            v1: 1.0,
        })
    }

    fn surface_bounds(&self) -> Result<ParameterBounds, Error> {
        Ok(ParameterBounds {
            u0: 0.0,
            u1: 1.0,
            v0: 0.0,
            v1: 1.0,
        })
    }

    fn surface_periodicity(&self) -> Result<SurfacePeriodicity, Error> {
        Ok(SurfacePeriodicity {
            u_periodic: false,
            v_periodic: false,
            u_period: 0.0,
            v_period: 0.0,
        })
    }

    fn face_is_part_of_domain(&self, _u: f64, _v: f64) -> Result<bool, Error> {
        Ok(true)
    }

    fn edge_value_at(&self, _t: f64) -> Result<Vec3, Error> {
        Ok(Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        })
    }

    fn edge_derivative_at(&self, _t: f64, _order: i32) -> Result<Vec3, Error> {
        Ok(Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        })
    }

    fn edge_curvature_at(&self, _t: f64) -> Result<f64, Error> {
        Ok(0.0)
    }

    fn edge_parameter_by_length(&self, _length: f64, _tolerance: f64) -> Result<f64, Error> {
        Ok(0.0)
    }

    fn edge_discretize(
        &self,
        _mode: i32,
        _value: f64,
        _curvature: f64,
        _minimum: i32,
        _first: f64,
        _last: f64,
    ) -> Result<Vec<Vec3>, Error> {
        Ok(Vec::new())
    }

    fn face_value_at(&self, _u: f64, _v: f64) -> Result<Vec3, Error> {
        Ok(Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        })
    }

    fn face_curvature_at(&self, _u: f64, _v: f64) -> Result<MinMax, Error> {
        Ok(MinMax { min: 0.0, max: 0.0 })
    }

    fn face_derivative_at(&self, _u: f64, _v: f64, _order: i32) -> Result<Derivatives, Error> {
        Ok(Derivatives {
            du: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            dv: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        })
    }

    fn face_uv_nodes(&self) -> Result<Vec<Uv>, Error> {
        Ok(Vec::new())
    }

    fn surface_normal(&self, _u: f64, _v: f64) -> Result<Vec3, Error> {
        Ok(Vec3 {
            x: 0.0,
            y: 0.0,
            z: 1.0,
        })
    }

    fn surface_parameter(&self, _point: Vec3) -> Result<Uv, Error> {
        Ok(Uv { u: 0.0, v: 0.0 })
    }

    fn surface_curvature(&self, _u: f64, _v: f64) -> Result<MinMax, Error> {
        Ok(MinMax { min: 0.0, max: 0.0 })
    }

    fn global_tolerance(&self, _mode: i32) -> Result<f64, Error> {
        Ok(0.0)
    }

    fn is_closed(&self) -> Result<bool, Error> {
        Ok(true)
    }

    fn is_equal(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {
        let _ = other;
        Ok(false)
    }

    fn is_partner(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {
        let _ = other;
        Ok(false)
    }

    fn dist_to_shape(&self, other: ShapeBorrow<'_>) -> Result<ShapeDistance, Error> {
        let _ = other;
        Ok(ShapeDistance {
            distance: 0.0,
            first: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            second: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        })
    }

    fn to_nurbs(&self) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn complement(&self) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn shell_free_edges(&self) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn face_validate(&self) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn fix_shape(
        &self,
        _precision: f64,
        _min_tolerance: f64,
        _max_tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn connect_edges_to_wires(&self, _shared: bool, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn split_edge(&self, _parameters: Vec<f64>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn with_orientation(&self, _orientation: String) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn section(&self, other: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {
        let _ = other;
        Ok(new_shape(0))
    }

    fn slice(&self, _direction: Vec3, _distance: f64) -> Result<Vec<ShapeHandle>, Error> {
        Ok(Vec::new())
    }

    fn is_seam(&self, other: ShapeBorrow<'_>) -> Result<bool, Error> {
        let _ = other;
        Ok(false)
    }

    fn is_inside(&self, _point: Vec3, _tolerance: f64, _check_face: bool) -> Result<bool, Error> {
        Ok(false)
    }

    fn face_normal_at(&self, _u: f64, _v: f64) -> Result<Vec3, Error> {
        Ok(Vec3 {
            x: 0.0,
            y: 0.0,
            z: 1.0,
        })
    }

    fn brep_string(&self) -> Result<String, Error> {
        Ok(String::new())
    }

    fn dump_string(&self) -> Result<String, Error> {
        Ok(String::new())
    }

    fn brep_binary(&self) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }

    fn step_bytes(&self) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }

    fn iges_bytes(&self) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }

    fn stl_bytes(&self, _deflection: f64) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }

    fn tolerance_in(
        &self,
        _minimum: f64,
        _maximum: f64,
        _kind: WitToleranceKind,
    ) -> Result<Vec<ShapeHandle>, Error> {
        Ok(Vec::new())
    }

    fn tolerance_over(
        &self,
        _value: f64,
        _kind: WitToleranceKind,
    ) -> Result<Vec<ShapeHandle>, Error> {
        Ok(Vec::new())
    }

    fn child_shapes_of_type(
        &self,
        _kind: String,
        _avoid: Option<String>,
    ) -> Result<Vec<ShapeHandle>, Error> {
        Ok(Vec::new())
    }

    fn common(&self, _other: ShapeBorrow<'_>, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn chamfer(
        &self,
        _edges: Vec<String>,
        _d1: f64,
        _d2: Option<f64>,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn revolve(&self, _center: Vec3, _axis: Vec3, _angle: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn ancestors(&self, _element: String, _kind: ElementKind) -> Result<Vec<String>, Error> {
        Ok(Vec::new())
    }

    fn continuity(&self, _a: String, _b: String) -> Option<Continuity> {
        None
    }
    // END GENERATED: fixture-shape

    fn make_thickness(
        &self,
        _closing_faces: Vec<ShapeBorrow<'_>>,
        _thickness: f64,
        _tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_offset(&self, _distance: f64, _join: i32) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn add_wire_to_face(&self, _wire: ShapeBorrow<'_>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn defeature(&self, _faces: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn project(&self, _tools: Vec<ShapeBorrow<'_>>) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn project_shape(
        &self,
        _tool: ShapeBorrow<'_>,
        _direction: Vec3,
        _parallel: bool,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn make_evolved(
        &self,
        _profile: ShapeBorrow<'_>,
        _join: i32,
        _axe_profile: bool,
        _solid: bool,
        _profile_on_spine: bool,
        _tolerance: f64,
    ) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn fix_tolerance(&self, _value: f64, _kind: WitToleranceKind) -> Result<(), Error> {
        Ok(())
    }

    fn limit_tolerance(
        &self,
        _tmin: f64,
        _tmax: f64,
        _kind: WitToleranceKind,
    ) -> Result<bool, Error> {
        Ok(false)
    }

    fn edge_center_of_curvature_at(&self, _t: f64) -> Result<Vec3, Error> {
        Ok(Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        })
    }

    fn shape_hash(&self) -> Result<u64, Error> {
        Ok(u64::from(self.id))
    }

    fn is_valid(&self) -> bool {
        true
    }

    fn element_kind(&self) -> Option<ElementKind> {
        Some(ElementKind::Solid)
    }

    fn count_sub_shapes(&self, kind: String) -> Result<u64, Error> {
        Ok(u64::from(match kind.as_str() {
            "Edge" => 1,
            "Face" => self.faces,
            _ => 0,
        }))
    }

    fn tessellate_binary(&self, _options: TessellationOptions) -> Result<Vec<u8>, Error> {
        let mesh = Tessellation {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![0, 1, 2],
            triangle_parts: vec![0],
            parts: vec!["Face1".to_string()],
            ..Tessellation::default()
        };
        Ok(encode_tessellation(&mesh))
    }

    fn save_shape(&self) -> Result<Vec<u8>, Error> {
        // `[1, 2, 3]` is the fixture's opaque payload; the fourth byte is the
        // live-shape count, so a test can observe the guest destructor.
        Ok(vec![
            1,
            2,
            3,
            LIVE.load(Ordering::Relaxed).min(u32::from(u8::MAX)) as u8,
        ])
    }
}

export!(Component);
