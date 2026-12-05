//! Wire protocol shared by the FerroCAD OCCT wasm kernel and its hosts.
//!
//! The kernel exports three functions (spec §3.2):
//!
//! ```text
//! alloc(len: u32) -> u32
//! dealloc(ptr: u32, len: u32)
//! invoke(op_id: u32, req_ptr: u32, req_len: u32) -> u64   // (ptr << 32) | len
//! ```
//!
//! A host allocates a request buffer in guest memory, calls `invoke`, and reads
//! back a response whose first byte is [`STATUS_OK`], [`STATUS_ERROR`] or
//! [`STATUS_UNSUPPORTED`]. The packed return value is `(ptr << 32) | len`, the
//! kernel's own convention (not `ferrocad_addon`'s `(len << 32) | ptr`).
//!
//! ## Opcodes
//!
//! Opcodes are **not** hand-numbered. Each op's wire id is the FNV-1a hash of its
//! stable wire name ([`op_id`]), computed at compile time by the [`op_registry!`]
//! macro. Two consequences:
//!
//! * adding an op never races another branch for "the next number", and deleting
//!   one never renumbers its neighbours;
//! * two wire names that hash to the same `u32` are a hard compile error
//!   (`E0081`, duplicate discriminant), so the id space stays collision-free.
//!
//! ## Typed ops
//!
//! Every op is a [`KernelOp`]: a `const ID` and typed [`Request`](KernelOp::Request)
//! / [`Response`](KernelOp::Response) that implement [`WireCodec`]. Standard ops
//! use `serde` + `postcard` over the DTOs below, which keeps the codec free of
//! positional field order. Two exceptions keep the fast paths cheap:
//!
//! * [`Tessellation`] uses the hand-written, length-prefixed raw codec
//!   ([`encode_tessellation`] / [`decode_tessellation`]) so large
//!   `Vec<u32>` / `Vec<[f32; 3]>` buffers do not pay varint overhead;
//! * `save_shape` / `load_shape` / `step_bytes` / `from_step_bytes` pass raw
//!   bytes through untouched ([`RawBytes`]).
//!
//! The `Reader` is hardened for a corrupt or hostile peer: list lengths are
//! checked against the remaining buffer before any allocation, and decoders
//! reject trailing bytes.
//!
//! The crate is deliberately kernel-free: it depends on `ferrocad_geom` for the
//! neutral [`Tessellation`] type and on `ferrocad_types` for geometry, not on
//! OCCT or Wasmtime.

use std::fmt;

use ferrocad_curves::{
    Arc, ArcOfHyperbola, ArcOfParabola, BezierCurve, Circle, CurveError, EdgeCurve, Ellipse,
    EllipticalArc, Hyperbola, Line, LineSegment, NurbsCurve, OffsetCurve, Parabola,
};
use ferrocad_geom::{
    Bspline2dData, BsplineEdit as GeomBsplineEdit, BsplineSurfaceData, Tessellation,
};
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};
use serde::{Deserialize, Serialize};

/// Bumped whenever the request/response layout changes incompatibly.
pub const ABI_VERSION: u8 = 2;

/// The response body follows successfully.
pub const STATUS_OK: u8 = 0;
/// The response body is a UTF-8 kernel error message.
pub const STATUS_ERROR: u8 = 1;
/// The guest does not know the requested opcode (a newer host, an older
/// `.wasm`). The body is empty; the host maps this to
/// [`ferrocad_geom::UnsupportedOperation`].
pub const STATUS_UNSUPPORTED: u8 = 2;

/// The wire opcode for a stable op name: FNV-1a, 32-bit.
///
/// `const`, so it can seed an enum discriminant and be checked for collisions at
/// compile time. Do not change the algorithm or an existing op's name without
/// treating it as a wire break.
pub const fn op_id(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let mut hash: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

/// Whether an op backs a `GeometryBackend` method or is transport-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    /// A `GeometryBackend` method: the host proxy must implement it.
    Trait,
    /// Transport housekeeping (`ping`, `drop_shape`): the host may send it
    /// without a matching trait method.
    Internal,
}

/// A value that can be serialised to an op request or response body.
pub trait WireEncode {
    fn encode(&self) -> Vec<u8>;
}

/// A value that can be deserialised from an op request or response body.
pub trait WireDecode: Sized {
    fn decode(bytes: &[u8]) -> Result<Self, WireError>;
}

/// Both directions of an op body codec.
pub trait WireCodec: WireEncode + WireDecode {}
impl<T: WireEncode + WireDecode> WireCodec for T {}

/// One kernel entry point: a stable id and typed request/response bodies.
pub trait KernelOp {
    /// The wire opcode ([`op_id`] of the op name).
    const ID: u32;
    type Request: WireCodec;
    type Response: WireCodec;
}

/// Declare the op registry: the single source of truth for the [`Op`] enum, the
/// opcode map, the kind, the wire name, and the typed request/response.
///
/// Adding an op is **one entry here**. The macro derives the enum (with hashed
/// discriminants), [`Op::ALL`], [`Op::from_u32`], [`Op::name`], [`Op::kind`],
/// [`Op::method`], the per-op marker type and its [`KernelOp`] impl. The guest
/// `dispatch` match is exhaustive, so it fails to compile until the arm is
/// added, and `tools/wasm_ops.py --check` fails until the host proxy method
/// exists too.
#[macro_export]
macro_rules! op_registry {
    ($(
        $(#[$meta:meta])*
        $variant:ident => $wire:literal, $kind:ident, $req:ty => $resp:ty;
    )*) => {
        /// One kernel entry point. The numeric value is `op_id($wire)`.
        #[repr(u32)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Op {
            $(
                $(#[$meta])*
                $variant = $crate::op_id($wire),
            )*
        }

        impl Op {
            /// Every op, in registry order.
            pub const ALL: &'static [Op] = &[$(Op::$variant),*];

            /// Decode a wire value, or `None` when it is not a known op.
            pub fn from_u32(value: u32) -> Option<Self> {
                Self::ALL.iter().copied().find(|op| op.code() == value)
            }

            /// The opcode on the wire (the hash of [`Op::name`]).
            pub const fn code(self) -> u32 {
                self as u32
            }

            /// The stable wire name (the `GeometryBackend` method for a trait op).
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }

            /// Whether the op backs a trait method or is transport-only.
            pub const fn kind(self) -> OpKind {
                match self {
                    $(Self::$variant => OpKind::$kind,)*
                }
            }

            /// The trait method this op backs, or `None` for an internal op.
            pub const fn method(self) -> Option<&'static str> {
                match self.kind() {
                    OpKind::Trait => Some(self.name()),
                    OpKind::Internal => None,
                }
            }
        }

        $(
            $(#[$meta])*
            #[derive(Clone, Copy, Debug)]
            pub struct $variant;

            impl KernelOp for $variant {
                const ID: u32 = $crate::op_id($wire);
                type Request = $req;
                type Response = $resp;
            }
        )*
    };
}

op_registry! {
    /// Empty request; the response is one byte, [`ABI_VERSION`].
    Ping => "ping", Internal, Empty => Version;
    /// A box with its corner at the origin.
    MakeBox => "make_box", Trait, MakeBoxRequest => ShapeId;
    /// Display tessellation of a shape (raw codec, not postcard).
    Tessellate => "tessellate", Trait, TessellateRequest => Mesh;
    /// Drop an arena entry (the host's last handle was released).
    DropShape => "drop_shape", Internal, ShapeId => Empty;
    /// Boolean union.
    Fuse => "fuse", Trait, BinaryRequest => ShapeId;
    /// Boolean difference.
    Cut => "cut", Trait, BinaryRequest => ShapeId;
    /// Serialise a shape to BRep bytes (raw passthrough).
    SaveShape => "save_shape", Trait, ShapeId => RawBytes;
    /// Reconstruct a shape from BRep bytes (raw passthrough).
    LoadShape => "load_shape", Trait, RawBytes => ShapeId;
    /// Fillet named edges.
    Fillet => "fillet", Trait, FilletRequest => ShapeId;
    /// Resolve a positional element name.
    Resolve => "resolve", Trait, ResolveRequest => Option<ShapeId>;
    /// Enumerate the sub-elements of one kind.
    Elements => "elements", Trait, ElementsRequest => Vec<ElementWire>;
    /// Write STEP bytes (raw passthrough).
    StepBytes => "step_bytes", Trait, ShapeId => RawBytes;
    /// Read STEP bytes (raw passthrough).
    FromStepBytes => "from_step_bytes", Trait, RawBytes => ShapeId;
    /// Apply a placement, returning a new shape.
    Place => "place", Trait, PlaceRequest => ShapeId;
    /// Re-bake a shape's placement in place.
    Relocate => "relocate", Trait, PlaceRequest => ShapeId;
    /// Apply a 4×4 affine transform, returning a new shape.
    Transform => "transform", Trait, TransformRequest => ShapeId;
    /// Whether the shape passes the kernel's validity analysis.
    IsValid => "is_valid", Trait, ShapeId => bool;
    /// Whether two shapes are the same topological entity.
    SameShape => "same_shape", Trait, EqualRequest => bool;
    /// Length, area, volume and centre of mass.
    MassProperties => "mass_properties", Trait, ShapeId => Option<MassPropertiesWire>;
    /// Axis-aligned bounds `(min, max)`.
    Bounds => "bounds", Trait, ShapeId => Option<BoundsWire>;
    /// First moments of volume `(lx, ly, lz)`.
    StaticMoments => "static_moments", Trait, ShapeId => Option<MomentsWire>;
    /// The 4×4 inertia matrix.
    InertiaMatrix => "inertia_matrix", Trait, ShapeId => Option<InertiaWire>;
    /// Bounds refined with the triangulation and tolerance flags.
    OptimalBounds => "optimal_bounds", Trait, OptimalBoundsRequest => Option<BoundsWire>;
    /// The kind of sub-shape a shape is (`Solid`, `Face`, …).
    ElementKind => "element_kind", Trait, ShapeId => Option<ElementKindWire>;
    /// Whether an edge is degenerate.
    IsDegenerate => "is_degenerate", Trait, ShapeId => bool;
    /// Whether an edge or shape is closed.
    IsClosed => "is_closed", Trait, ShapeId => bool;
    /// Whether `a` is a seam edge of face `b`.
    IsSeam => "is_seam", Trait, EqualRequest => bool;
    /// Whether the shape is unbounded in any direction.
    IsInfinite => "is_infinite", Trait, ShapeId => bool;
    /// The shape's geometric tolerance.
    ShapeTolerance => "shape_tolerance", Trait, ShapeId => f64;
    /// The parameter range `(first, last)` of an edge.
    EdgeParameterRange => "edge_parameter_range", Trait, ShapeId => RangeWire;
    /// A face's boundary bounds in its surface's UV space.
    FaceParameterRange => "face_parameter_range", Trait, ShapeId => UvBoundsWire;
    /// A stable hash of the shape.
    ShapeHash => "shape_hash", Trait, ShapeId => u64;
    /// The outer wire of a face.
    OuterWire => "outer_wire", Trait, ShapeId => Option<ShapeId>;
    /// The immediate sub-shapes of a shape (one level down).
    Children => "children", Trait, ShapeId => Vec<ShapeId>;
    /// Count of sub-shapes of a named kind (`Face`, `Edge`, …).
    CountSubShapes => "count_sub_shapes", Trait, SubShapeCountRequest => u64;
    /// A copy with redundant edges/faces unified.
    Clean => "clean", Trait, ShapeId => Option<ShapeId>;
    /// The shape with reversed orientation.
    Reversed => "reversed", Trait, ShapeId => ShapeId;
    /// A sphere of `radius` at `center`.
    MakeSphere => "make_sphere", Trait, SphereRequest => ShapeId;
    /// A cylinder from `base` along `direction`.
    MakeCylinder => "make_cylinder", Trait, CylinderRequest => ShapeId;
    /// A (truncated) cone from `base` along `direction`.
    MakeCone => "make_cone", Trait, ConeRequest => ShapeId;
    /// A vertex at a point.
    MakeVertex => "make_vertex", Trait, VertexRequest => ShapeId;
    /// A compound of the given shapes.
    MakeCompound => "make_compound", Trait, CompoundRequest => ShapeId;
    /// An edge from an analytic curve.
    MakeEdge => "make_edge", Trait, CurveWire => ShapeId;
    /// A wire from edges, in call order.
    MakeWire => "make_wire", Trait, ShapeListRequest => ShapeId;
    /// A face from its wires (the first is the outer wire).
    MakeFace => "make_face", Trait, ShapeListRequest => ShapeId;
    /// One face per wire.
    MakeFaces => "make_faces", Trait, ShapeListRequest => ShapeId;
    /// Add an inner wire to a face.
    AddWireToFace => "add_wire_to_face", Trait, EqualRequest => ShapeId;
    /// A solid from a shell.
    MakeSolid => "make_solid", Trait, ShapeId => ShapeId;
    /// A shell from faces.
    MakeShell => "make_shell", Trait, ShapeListRequest => ShapeId;
    /// A shell from boundary wires.
    MakeShellFromWires => "make_shell_from_wires", Trait, ShapeListRequest => ShapeId;
    /// A composite solid from solids.
    MakeCompSolid => "make_comp_solid", Trait, ShapeListRequest => ShapeId;
    /// Sew a shape's faces within a tolerance.
    Sew => "sew", Trait, SewRequest => ShapeId;
    /// Connect edges into wires.
    ConnectEdgesToWires => "connect_edges_to_wires", Trait, ConnectEdgesRequest => ShapeId;
    /// Build a wire set from a shape (`Shape.makeWires`).
    MakeWires => "make_wires", Trait, MakeWiresRequest => ShapeId;
    /// Apply a matrix, optionally copying the shape.
    TransformGeometry => "transform_geometry", Trait, TransformGeometryRequest => ShapeId;
    /// Apply a general (possibly scaling) matrix.
    GeneralTransform => "general_transform", Trait, TransformRequest => ShapeId;
    /// Repair a shape with the kernel fixer.
    FixShape => "fix_shape", Trait, FixShapeRequest => ShapeId;
    /// Remove the named faces.
    Defeature => "defeature", Trait, ShapeAndListRequest => ShapeId;
    /// Offset a solid's faces.
    MakeOffset => "make_offset", Trait, OffsetRequest => ShapeId;
    /// Offset a planar shape in 2D.
    Offset2d => "offset_2d", Trait, Offset2dRequest => ShapeId;
    /// Hollow a solid into a shell of `thickness`.
    MakeThickness => "make_thickness", Trait, ThicknessRequest => ShapeId;
    /// The section curve of two shapes.
    Section => "section", Trait, EqualRequest => ShapeId;
    /// Project a shape onto its tools.
    Project => "project", Trait, ShapeAndListRequest => ShapeId;
    /// Project a tool onto a target along a direction.
    ProjectShape => "project_shape", Trait, ProjectShapeRequest => ShapeId;
    /// The complement (opposite orientation) of a shape.
    Complement => "complement", Trait, ShapeId => ShapeId;
    /// Remove the internal wires smaller than `minimum_area`.
    RemoveInternalWires => "remove_internal_wires", Trait, RemoveInternalRequest => ShapeBoolWire;
    /// Split an edge at parameters.
    SplitEdge => "split_edge", Trait, SplitEdgeRequest => ShapeId;
    /// Remove a sub-shape, reporting the boolean history's replacement.
    RemoveShape => "remove_shape", Trait, EqualRequest => ShapeId;
    /// Replace a sub-shape with another, reporting the boolean history.
    ReplaceShape => "replace_shape", Trait, ReplaceRequest => ShapeId;
    /// Copy a shape with a different orientation name.
    WithOrientation => "with_orientation", Trait, OrientationRequest => ShapeId;
    /// Slice a shape with a plane normal to `direction`.
    Slice => "slice", Trait, SliceRequest => Vec<ShapeId>;
    /// Loft a solid or shell through wires.
    MakeLoft => "make_loft", Trait, LoftRequest => ShapeId;
    /// A ruled surface between two shapes.
    MakeRuledSurface => "make_ruled_surface", Trait, EqualRequest => ShapeId;
    /// Sweep a profile along a spine.
    MakePipe => "make_pipe", Trait, PipeRequest => ShapeId;
    /// A face filling a set of edges.
    MakeFilledFace => "make_filled_face", Trait, ShapeListRequest => ShapeId;
    /// An evolved (draft-angle) sweep.
    MakeEvolved => "make_evolved", Trait, EvolvedRequest => ShapeId;
    /// Read a shape from the kernel's ASCII BRep text.
    FromBrepString => "from_brep_string", Trait, String => ShapeId;
    /// The kernel's diagnostic dump of a shape.
    DumpString => "dump_string", Trait, ShapeId => String;
    /// Write the kernel's binary BRep format (raw passthrough).
    BrepBinary => "brep_binary", Trait, ShapeId => RawBytes;
    /// Read the kernel's binary BRep format (raw passthrough).
    FromBrepBinary => "from_brep_binary", Trait, RawBytes => ShapeId;
    /// Write IGES bytes (raw passthrough).
    IgesBytes => "iges_bytes", Trait, ShapeId => RawBytes;
    /// Read IGES bytes (raw passthrough).
    FromIgesBytes => "from_iges_bytes", Trait, RawBytes => ShapeId;
    /// Write binary STL bytes at a deflection (raw passthrough).
    StlBytes => "stl_bytes", Trait, ShapeDeflectionRequest => RawBytes;
    /// The minimum distance between two shapes and the two closest points.
    DistToShape => "dist_to_shape", Trait, EqualRequest => ShapeDistanceWire;
    /// The global tolerance of a shape (`Shape.globalTolerance`).
    GlobalTolerance => "global_tolerance", Trait, GlobalToleranceRequest => f64;
    /// Clamp sub-shape tolerances into a window.
    LimitTolerance => "limit_tolerance", Trait, ToleranceWindowRequest => bool;
    /// The sub-shapes whose tolerance is in a window.
    ToleranceIn => "tolerance_in", Trait, ToleranceWindowRequest => Vec<ShapeId>;
    /// The sub-shapes whose tolerance exceeds a value.
    ToleranceOver => "tolerance_over", Trait, ToleranceOverRequest => Vec<ShapeId>;
    /// Force the selected sub-shape tolerances (in place).
    FixTolerance => "fix_tolerance", Trait, FixToleranceRequest => Empty;
    /// The free edges of a shell.
    ShellFreeEdges => "shell_free_edges", Trait, ShapeId => ShapeId;
    /// Whether a point lies inside a solid.
    IsInside => "is_inside", Trait, IsInsideRequest => bool;
    /// Whether two shapes share one `TShape`/location.
    IsPartner => "is_partner", Trait, EqualRequest => bool;
    /// An interpolating B-spline edge through points.
    MakeBsplineEdge => "make_bspline_edge", Trait, PointsRequest => ShapeId;
    /// A B-spline edge from its poles and degree.
    MakeBsplinePoles => "make_bspline_poles", Trait, PolesRequest => ShapeId;
    /// Convert a shape's geometry to NURBS.
    ToNurbs => "to_nurbs", Trait, ShapeId => ShapeId;
    /// The knot/bounds description of a B-spline surface through a point grid.
    BsplineSurfaceInterpolate => "bspline_surface_interpolate", Trait, GridRequest => BsplineSurfaceWire;
    /// A B-spline face through a point grid.
    BsplineSurfaceFace => "bspline_surface_face", Trait, GridRequest => ShapeId;
    /// The 2D B-spline representation of an edge on a face's surface.
    FaceCurveOnSurface => "face_curve_on_surface", Trait, EqualRequest => Option<Bspline2dWire>;
    /// Repair a face with the kernel validator.
    FaceValidate => "face_validate", Trait, ShapeId => ShapeId;
    /// Apply one edit to a NURBS curve.
    BsplineEdit => "bspline_edit", Trait, BsplineEditRequest => NurbsCurveWire;
    /// Revolve a shape about an axis.
    Revolve => "revolve", Trait, RevolveRequest => ShapeId;
    /// Chamfer named edges.
    Chamfer => "chamfer", Trait, ChamferRequest => ShapeId;
    /// Remove a set of sub-shapes.
    RemoveShapes => "remove_shapes", Trait, ShapeAndListRequest => ShapeId;
    /// Replace sub-shapes with their partners.
    ReplaceShapes => "replace_shapes", Trait, ReplaceManyRequest => ShapeId;
    /// The compound/comp-solid members of a shape.
    SubShapesOfType => "sub_shapes_of_type", Trait, KindRequest => Vec<ShapeId>;
    /// The immediate children of a kind, excluding `avoid`.
    ChildShapesOfType => "child_shapes_of_type", Trait, ChildKindRequest => Vec<ShapeId>;
    /// The general fuse of a set of shapes, with the per-operand pieces.
    GeneralFuse => "general_fuse", Trait, GeneralFuseRequest => GeneralFuseWire;
    /// Split a shape by `(tool, face)` pairs.
    SplitShape => "split_shape", Trait, SplitShapeRequest => SplitShapeWire;
    /// Build a shape from a triangle mesh.
    MakeShapeFromMesh => "make_shape_from_mesh", Trait, MeshRequest => ShapeId;
    /// The higher-level elements an element belongs to.
    Ancestors => "ancestors", Trait, AncestorsRequest => Vec<ElementWire>;
    /// How smoothly two adjacent elements meet.
    Continuity => "continuity", Trait, ContinuityRequest => Option<ContinuityWire>;
    /// An exact circular or conical helix edge.
    MakeHelix => "make_helix", Trait, HelixRequest => ShapeId;
    /// A thread solid lofted on coaxial cylinders.
    MakeThread => "make_thread", Trait, ThreadRequest => ShapeId;
    /// A fillet whose radius runs from `start` to `end` along each edge.
    FilletVariable => "fillet_variable", Trait, FilletVariableRequest => ShapeId;
    /// A face on an elementary surface bounded by wires.
    MakeFaceOnSurface => "make_face_on_surface", Trait, FaceOnSurfaceRequest => ShapeId;
    /// The face of a surface over a parameter rectangle.
    MakeFaceOnBand => "make_face_on_band", Trait, FaceOnBandRequest => ShapeId;
    /// Boolean intersection.
    Common => "common", Trait, BinaryRequest => ShapeId;
    /// Whether two shapes are geometrically equal.
    IsEqual => "is_equal", Trait, EqualRequest => bool;
    /// A refined copy with its relations.
    Refine => "refine", Trait, ShapeId => Option<ShapeId>;
    /// The point of a vertex.
    VertexPoint => "vertex_point", Trait, ShapeId => Option<PointWire>;
    /// Extrude a shape along a vector.
    Extrude => "extrude", Trait, ExtrudeRequest => ShapeId;
    /// The FreeCAD shape type name.
    ShapeType => "shape_type", Trait, ShapeId => Option<String>;
    /// The shape's orientation name.
    Orientation => "orientation", Trait, ShapeId => Option<String>;
    /// The analytic surface type name of a face.
    SurfaceType => "surface_type", Trait, ShapeId => Option<String>;
    /// The kernel's ASCII BRep text.
    BrepString => "brep_string", Trait, ShapeId => String;
    /// Principal moments, axes and radii of gyration.
    PrincipalProperties => "principal_properties", Trait, ShapeId => Option<PrincipalPropertiesWire>;
    /// The elementary description of a face's backing surface.
    SurfaceData => "surface_data", Trait, ShapeId => Option<SurfaceDataWire>;
    /// The normal of the plane a face lies in.
    PlanarNormal => "planar_normal", Trait, ShapeId => Option<PointWire>;
    /// The analytic curve behind an edge.
    CurveOf => "curve_of", Trait, ShapeId => CurveWire;
    /// The direction of a straight edge.
    LineDirection => "line_direction", Trait, ShapeId => Option<PointWire>;
    /// Evaluate an edge's curve at a parameter.
    EdgeValueAt => "edge_value_at", Trait, EdgeParameterRequest => PointWire;
    /// A derivative of an edge's curve at a parameter.
    EdgeDerivativeAt => "edge_derivative_at", Trait, EdgeDerivativeRequest => PointWire;
    /// The curvature of an edge's curve at a parameter.
    EdgeCurvatureAt => "edge_curvature_at", Trait, EdgeParameterRequest => f64;
    /// The centre of curvature of an edge's curve at a parameter.
    EdgeCenterOfCurvatureAt => "edge_center_of_curvature_at", Trait, EdgeParameterRequest => PointWire;
    /// The parameter at an arc length along an edge.
    EdgeParameterByLength => "edge_parameter_by_length", Trait, EdgeByLengthRequest => f64;
    /// Discretize an edge into points.
    EdgeDiscretize => "edge_discretize", Trait, EdgeDiscretizeRequest => Vec<PointWire>;
    /// The vertex at the start of an edge.
    EdgeFirstVertex => "edge_first_vertex", Trait, ShapeId => ShapeId;
    /// The vertex at the end of an edge.
    EdgeLastVertex => "edge_last_vertex", Trait, ShapeId => ShapeId;
    /// Evaluate a face's surface at a UV parameter.
    FaceValueAt => "face_value_at", Trait, SurfaceParameterRequest => PointWire;
    /// The surface normal of a face at a UV parameter.
    FaceNormalAt => "face_normal_at", Trait, SurfaceParameterRequest => PointWire;
    /// The principal curvatures of a face at a UV parameter.
    FaceCurvatureAt => "face_curvature_at", Trait, SurfaceParameterRequest => CurvatureWire;
    /// The first derivatives of a face's surface at a UV parameter.
    FaceDerivativeAt => "face_derivative_at", Trait, FaceDerivativeRequest => DerivativesWire;
    /// The UV nodes of a face's triangulation.
    FaceUvNodes => "face_uv_nodes", Trait, ShapeId => Vec<UvWire>;
    /// The normal of a face's surface at a UV parameter.
    SurfaceNormal => "surface_normal", Trait, SurfaceParameterRequest => PointWire;
    /// The UV parameter of a point on a face's surface.
    SurfaceParameter => "surface_parameter", Trait, SurfacePointRequest => UvWire;
    /// The parameter bounds of a face's surface.
    SurfaceBounds => "surface_bounds", Trait, ShapeId => UvBoundsWire;
    /// The principal curvatures of a face's surface at a UV parameter.
    SurfaceCurvature => "surface_curvature", Trait, SurfaceParameterRequest => CurvatureWire;
    /// Whether each surface direction is periodic, and its period.
    SurfacePeriodicity => "surface_periodicity", Trait, ShapeId => PeriodicityWire;
    /// Whether a UV parameter lies inside a face's trimmed domain.
    FaceIsPartOfDomain => "face_is_part_of_domain", Trait, SurfaceParameterRequest => bool;
}

// ---------------------------------------------------------------------------
// Typed request/response DTOs. `ferrocad_geom` stays dependency-free; these
// mirror the neutral geometry types only at the wire boundary.
// ---------------------------------------------------------------------------

/// A shape id in the guest arena.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShapeId {
    pub id: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MakeBoxRequest {
    pub length: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct BinaryRequest {
    pub a: u32,
    pub b: u32,
    pub tolerance: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PlaceRequest {
    pub shape: u32,
    pub placement: PlacementWire,
}

/// A 4×4 affine matrix in `ferrocad_types::Matrix4`'s row-major order.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TransformRequest {
    pub shape: u32,
    pub matrix: [f64; 16],
}

/// `ferrocad_types::Placement` in wire form.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PlacementWire {
    pub base: [f64; 3],
    pub q: [f64; 4],
    pub raw_axis: Option<[f64; 3]>,
}

impl PlacementWire {
    pub fn from_placement(placement: &Placement) -> Self {
        Self {
            base: [placement.base.x, placement.base.y, placement.base.z],
            q: placement.rotation.q,
            raw_axis: placement
                .rotation
                .raw_axis
                .map(|axis| [axis.x, axis.y, axis.z]),
        }
    }

    pub fn to_placement(&self) -> Placement {
        Placement {
            base: Vector3::new(self.base[0], self.base[1], self.base[2]),
            rotation: Rotation {
                q: self.q,
                raw_axis: self
                    .raw_axis
                    .map(|axis| Vector3::new(axis[0], axis[1], axis[2])),
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilletRequest {
    pub shape: u32,
    pub edges: Vec<String>,
    pub radius: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolveRequest {
    pub shape: u32,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ElementsRequest {
    pub shape: u32,
    pub kind: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ElementWire {
    pub name: String,
    pub shape: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TessellateRequest {
    pub shape: u32,
    pub linear: Option<f64>,
    pub angular: f64,
    pub relative: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MassPropertiesWire {
    pub length: f64,
    pub area: f64,
    pub volume: f64,
    pub center: [f64; 3],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct BoundsWire {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct InertiaWire {
    pub m: [f64; 16],
}

/// The first moments of volume `(lx, ly, lz)`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MomentsWire(pub [f64; 3]);

/// A sub-shape kind as a wire byte (0 = solid … 5 = vertex).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ElementKindWire(pub u8);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubShapeCountRequest {
    pub shape: u32,
    pub kind: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SphereRequest {
    pub radius: f64,
    pub center: [f64; 3],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CylinderRequest {
    pub radius: f64,
    pub height: f64,
    pub base: [f64; 3],
    pub direction: [f64; 3],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ConeRequest {
    pub radius1: f64,
    pub radius2: f64,
    pub height: f64,
    pub base: [f64; 3],
    pub direction: [f64; 3],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct VertexRequest {
    pub point: [f64; 3],
}

/// A list of arena shape ids, in call order.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShapeListRequest {
    pub shapes: Vec<u32>,
}

/// A shape and the sewing tolerance.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SewRequest {
    pub shape: u32,
    pub tolerance: f64,
}

/// `Shape.connectEdgesToWires`: shared-edge policy and tolerance.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ConnectEdgesRequest {
    pub shape: u32,
    pub shared: bool,
    pub tolerance: f64,
}

/// `Shape.makeWires`: the operation name and tolerance.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MakeWiresRequest {
    pub shape: u32,
    pub op: String,
    pub tolerance: f64,
}

/// `Shape.transformGeometry`: a matrix and whether the source is copied.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TransformGeometryRequest {
    pub shape: u32,
    pub matrix: [f64; 16],
    pub copy: bool,
}

/// `Shape.fix`: the precision and tolerance window.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct FixShapeRequest {
    pub shape: u32,
    pub precision: f64,
    pub min_tolerance: f64,
    pub max_tolerance: f64,
}

/// A shape plus a list of sub-shapes (faces to remove, tools to project).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShapeAndListRequest {
    pub shape: u32,
    pub others: Vec<u32>,
}

/// `Shape.makeOffsetShape`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct OffsetRequest {
    pub shape: u32,
    pub distance: f64,
    pub join: i32,
}

/// `Shape.makeOffset2DShape`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Offset2dRequest {
    pub shape: u32,
    pub offset: f64,
    pub join: i32,
    pub fill: bool,
    pub open_result: bool,
    pub intersection: bool,
}

/// `Shape.makeThickness`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThicknessRequest {
    pub shape: u32,
    pub closing_faces: Vec<u32>,
    pub thickness: f64,
    pub tolerance: f64,
}

/// `Shape.project` (a tool onto a target along a direction).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ProjectShapeRequest {
    pub target: u32,
    pub tool: u32,
    pub direction: [f64; 3],
    pub parallel: bool,
}

/// `Shape.removeInternalWires`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RemoveInternalRequest {
    pub shape: u32,
    pub minimum_area: f64,
}

/// A shape plus the boolean's `performed` flag.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ShapeBoolWire {
    pub shape: u32,
    pub performed: bool,
}

/// `Shape.split` (an edge and the parameters to split at).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SplitEdgeRequest {
    pub edge: u32,
    pub parameters: Vec<f64>,
}

/// `Shape.replaceShape`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ReplaceRequest {
    pub shape: u32,
    pub from: u32,
    pub to: u32,
}

/// `Shape.Orientation` as a copy.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrientationRequest {
    pub shape: u32,
    pub orientation: String,
}

/// `Shape.slice` (a plane normal to `direction`, offset along it).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SliceRequest {
    pub shape: u32,
    pub direction: [f64; 3],
    pub distance: f64,
}

/// `Shape.makeLoft` (wires, and whether to close the result into a solid).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoftRequest {
    pub wires: Vec<u32>,
    pub solid: bool,
}

/// `Shape.makePipe`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PipeRequest {
    pub spine: u32,
    pub profile: u32,
    pub tolerance: f64,
}

/// A shape and a tessellation deflection.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ShapeDeflectionRequest {
    pub shape: u32,
    pub deflection: f64,
}

/// The sub-shapes a tolerance query selects (`ferrocad_geom::ToleranceKind`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum ToleranceKindWire {
    All,
    Vertex,
    Edge,
    Face,
    Wire,
    Shell,
    Solid,
}

impl From<ferrocad_geom::ToleranceKind> for ToleranceKindWire {
    fn from(kind: ferrocad_geom::ToleranceKind) -> Self {
        match kind {
            ferrocad_geom::ToleranceKind::All => Self::All,
            ferrocad_geom::ToleranceKind::Vertex => Self::Vertex,
            ferrocad_geom::ToleranceKind::Edge => Self::Edge,
            ferrocad_geom::ToleranceKind::Face => Self::Face,
            ferrocad_geom::ToleranceKind::Wire => Self::Wire,
            ferrocad_geom::ToleranceKind::Shell => Self::Shell,
            ferrocad_geom::ToleranceKind::Solid => Self::Solid,
        }
    }
}

impl From<ToleranceKindWire> for ferrocad_geom::ToleranceKind {
    fn from(kind: ToleranceKindWire) -> Self {
        match kind {
            ToleranceKindWire::All => Self::All,
            ToleranceKindWire::Vertex => Self::Vertex,
            ToleranceKindWire::Edge => Self::Edge,
            ToleranceKindWire::Face => Self::Face,
            ToleranceKindWire::Wire => Self::Wire,
            ToleranceKindWire::Shell => Self::Shell,
            ToleranceKindWire::Solid => Self::Solid,
        }
    }
}

/// `Shape.globalTolerance` (the `ShapeAnalysis` tolerance mode).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct GlobalToleranceRequest {
    pub shape: u32,
    pub mode: i32,
}

/// A tolerance window and the sub-shape kind it applies to.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ToleranceWindowRequest {
    pub shape: u32,
    pub minimum: f64,
    pub maximum: f64,
    pub kind: ToleranceKindWire,
}

/// A tolerance floor and the sub-shape kind it applies to.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ToleranceOverRequest {
    pub shape: u32,
    pub value: f64,
    pub kind: ToleranceKindWire,
}

/// `Shape.fixTolerance`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct FixToleranceRequest {
    pub shape: u32,
    pub value: f64,
    pub kind: ToleranceKindWire,
}

/// `Solid.isInside`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct IsInsideRequest {
    pub shape: u32,
    pub point: [f64; 3],
    pub tolerance: f64,
    pub check_face: bool,
}

/// A list of 3D points and a periodicity flag.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PointsRequest {
    pub points: Vec<[f64; 3]>,
    pub periodic: bool,
}

/// Poles, degree and periodicity.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolesRequest {
    pub poles: Vec<[f64; 3]>,
    pub degree: i32,
    pub periodic: bool,
}

/// A grid of 3D points (rows of surface poles or samples).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GridRequest {
    pub rows: Vec<Vec<[f64; 3]>>,
}

/// `BsplineSurfaceData`: expanded knots and parameter bounds.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BsplineSurfaceWire {
    pub u_knots: Vec<f64>,
    pub v_knots: Vec<f64>,
    pub u_bounds: [f64; 2],
    pub v_bounds: [f64; 2],
}

impl From<&BsplineSurfaceData> for BsplineSurfaceWire {
    fn from(data: &BsplineSurfaceData) -> Self {
        Self {
            u_knots: data.u_knots.clone(),
            v_knots: data.v_knots.clone(),
            u_bounds: [data.u_bounds.0, data.u_bounds.1],
            v_bounds: [data.v_bounds.0, data.v_bounds.1],
        }
    }
}

impl From<BsplineSurfaceWire> for BsplineSurfaceData {
    fn from(wire: BsplineSurfaceWire) -> Self {
        Self {
            u_knots: wire.u_knots,
            v_knots: wire.v_knots,
            u_bounds: (wire.u_bounds[0], wire.u_bounds[1]),
            v_bounds: (wire.v_bounds[0], wire.v_bounds[1]),
        }
    }
}

/// `Bspline2dData` in wire form.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bspline2dWire {
    pub degree: i32,
    pub periodic: bool,
    pub rational: bool,
    pub poles: Vec<[f64; 2]>,
    pub weights: Vec<f64>,
    pub knots: Vec<f64>,
    pub multiplicities: Vec<i32>,
    pub first_parameter: f64,
    pub last_parameter: f64,
}

impl From<&Bspline2dData> for Bspline2dWire {
    fn from(data: &Bspline2dData) -> Self {
        Self {
            degree: data.degree,
            periodic: data.periodic,
            rational: data.rational,
            poles: data.poles.iter().map(|(u, v)| [*u, *v]).collect(),
            weights: data.weights.clone(),
            knots: data.knots.clone(),
            multiplicities: data.multiplicities.clone(),
            first_parameter: data.first_parameter,
            last_parameter: data.last_parameter,
        }
    }
}

impl From<Bspline2dWire> for Bspline2dData {
    fn from(wire: Bspline2dWire) -> Self {
        Self {
            degree: wire.degree,
            periodic: wire.periodic,
            rational: wire.rational,
            poles: wire.poles.iter().map(|p| (p[0], p[1])).collect(),
            weights: wire.weights,
            knots: wire.knots,
            multiplicities: wire.multiplicities,
            first_parameter: wire.first_parameter,
            last_parameter: wire.last_parameter,
        }
    }
}

/// `ferrocad_curves::NurbsCurve` in wire form.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NurbsCurveWire {
    pub degree: i32,
    pub knots: Vec<f64>,
    pub mults: Vec<i32>,
    pub poles: Vec<[f64; 3]>,
    pub weights: Vec<f64>,
    pub periodic: bool,
}

impl From<&NurbsCurve> for NurbsCurveWire {
    fn from(curve: &NurbsCurve) -> Self {
        Self {
            degree: curve.degree(),
            knots: curve.knots().to_vec(),
            mults: curve.mults().to_vec(),
            poles: curve.poles().iter().map(|pole| arr(*pole)).collect(),
            weights: curve.weights().to_vec(),
            periodic: curve.is_periodic(),
        }
    }
}

impl TryFrom<NurbsCurveWire> for NurbsCurve {
    type Error = WireError;

    fn try_from(wire: NurbsCurveWire) -> Result<Self, WireError> {
        let poles: Vec<Vector3> = wire.poles.iter().map(|pole| v3(*pole)).collect();
        let curve = if wire.periodic {
            NurbsCurve::new_periodic(wire.degree, wire.knots, wire.mults, poles, wire.weights)
        } else {
            NurbsCurve::new(wire.degree, wire.knots, wire.mults, poles, wire.weights)
        };
        curve.map_err(|_| WireError("invalid NURBS curve"))
    }
}

/// `BsplineEdit` in wire form.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum BsplineEditWire {
    IncreaseDegree {
        degree: i32,
    },
    IncreaseMultiplicity {
        index: i32,
        multiplicity: i32,
    },
    IncreaseMultiplicityRange {
        from_index: i32,
        to_index: i32,
        multiplicity: i32,
    },
    IncrementMultiplicity {
        from_index: i32,
        to_index: i32,
        increment: i32,
    },
    InsertKnots {
        knots: Vec<f64>,
        multiplicities: Vec<i32>,
        tolerance: f64,
        add: bool,
    },
    SetKnot {
        index: i32,
        value: f64,
        multiplicity: Option<i32>,
    },
    Segment {
        u1: f64,
        u2: f64,
    },
    RemoveKnot {
        index: i32,
        multiplicity: i32,
        tolerance: f64,
    },
    SetPeriodicity {
        periodic: bool,
    },
}

impl From<&GeomBsplineEdit> for BsplineEditWire {
    fn from(edit: &GeomBsplineEdit) -> Self {
        match edit.clone() {
            GeomBsplineEdit::IncreaseDegree { degree } => Self::IncreaseDegree { degree },
            GeomBsplineEdit::IncreaseMultiplicity {
                index,
                multiplicity,
            } => Self::IncreaseMultiplicity {
                index,
                multiplicity,
            },
            GeomBsplineEdit::IncreaseMultiplicityRange {
                from_index,
                to_index,
                multiplicity,
            } => Self::IncreaseMultiplicityRange {
                from_index,
                to_index,
                multiplicity,
            },
            GeomBsplineEdit::IncrementMultiplicity {
                from_index,
                to_index,
                increment,
            } => Self::IncrementMultiplicity {
                from_index,
                to_index,
                increment,
            },
            GeomBsplineEdit::InsertKnots {
                knots,
                multiplicities,
                tolerance,
                add,
            } => Self::InsertKnots {
                knots,
                multiplicities,
                tolerance,
                add,
            },
            GeomBsplineEdit::SetKnot {
                index,
                value,
                multiplicity,
            } => Self::SetKnot {
                index,
                value,
                multiplicity,
            },
            GeomBsplineEdit::Segment { u1, u2 } => Self::Segment { u1, u2 },
            GeomBsplineEdit::RemoveKnot {
                index,
                multiplicity,
                tolerance,
            } => Self::RemoveKnot {
                index,
                multiplicity,
                tolerance,
            },
            GeomBsplineEdit::SetPeriodicity { periodic } => Self::SetPeriodicity { periodic },
        }
    }
}

impl From<BsplineEditWire> for GeomBsplineEdit {
    fn from(edit: BsplineEditWire) -> Self {
        match edit {
            BsplineEditWire::IncreaseDegree { degree } => Self::IncreaseDegree { degree },
            BsplineEditWire::IncreaseMultiplicity {
                index,
                multiplicity,
            } => Self::IncreaseMultiplicity {
                index,
                multiplicity,
            },
            BsplineEditWire::IncreaseMultiplicityRange {
                from_index,
                to_index,
                multiplicity,
            } => Self::IncreaseMultiplicityRange {
                from_index,
                to_index,
                multiplicity,
            },
            BsplineEditWire::IncrementMultiplicity {
                from_index,
                to_index,
                increment,
            } => Self::IncrementMultiplicity {
                from_index,
                to_index,
                increment,
            },
            BsplineEditWire::InsertKnots {
                knots,
                multiplicities,
                tolerance,
                add,
            } => Self::InsertKnots {
                knots,
                multiplicities,
                tolerance,
                add,
            },
            BsplineEditWire::SetKnot {
                index,
                value,
                multiplicity,
            } => Self::SetKnot {
                index,
                value,
                multiplicity,
            },
            BsplineEditWire::Segment { u1, u2 } => Self::Segment { u1, u2 },
            BsplineEditWire::RemoveKnot {
                index,
                multiplicity,
                tolerance,
            } => Self::RemoveKnot {
                index,
                multiplicity,
                tolerance,
            },
            BsplineEditWire::SetPeriodicity { periodic } => Self::SetPeriodicity { periodic },
        }
    }
}

/// `Shape.revolve` (an axis and a sweep angle in radians).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RevolveRequest {
    pub shape: u32,
    pub center: [f64; 3],
    pub axis: [f64; 3],
    pub angle: f64,
}

/// `Shape.makeChamfer` (named edges and the two distances).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChamferRequest {
    pub shape: u32,
    pub edges: Vec<String>,
    pub d1: f64,
    pub d2: Option<f64>,
}

/// `Shape.replaceShapes` (parallel `from`/`to` lists).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplaceManyRequest {
    pub shape: u32,
    pub from: Vec<u32>,
    pub to: Vec<u32>,
}

/// A shape and the sub-shape kind name.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KindRequest {
    pub shape: u32,
    pub kind: String,
}

/// `general_fuse` (a set of shapes and the fuse tolerance).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneralFuseRequest {
    pub shapes: Vec<u32>,
    pub tolerance: f64,
}

/// The general-fuse result: one shape and the pieces each operand became.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneralFuseWire {
    pub shape: u32,
    pub pieces: Vec<Vec<u32>>,
}

/// `Shape.split` (the shape, `(tool, face)` pairs and the interior check).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SplitShapeRequest {
    pub shape: u32,
    pub tools: Vec<[u32; 2]>,
    pub check_interior: bool,
}

/// The two groups `split_shape` reports.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SplitShapeWire {
    pub direct: Vec<u32>,
    pub left: Vec<u32>,
}

/// `Shape.makeShapeFromMesh` (points, triangle facets and the sewing options).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshRequest {
    pub points: Vec<[f64; 3]>,
    pub facets: Vec<[u32; 3]>,
    pub tolerance: f64,
    pub sew: bool,
}

/// `Shape.ancestors` (a named element and the kind to look for).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AncestorsRequest {
    pub shape: u32,
    pub element: String,
    pub kind: ElementKindWire,
}

/// `continuity` (the shape and the two element shapes to compare).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ContinuityRequest {
    pub shape: u32,
    pub a: u32,
    pub b: u32,
}

/// A continuity level, as a wire code.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ContinuityWire(pub u8);

impl From<ferrocad_geom::Continuity> for ContinuityWire {
    fn from(continuity: ferrocad_geom::Continuity) -> Self {
        use ferrocad_geom::Continuity;
        ContinuityWire(match continuity {
            Continuity::C0 => 0,
            Continuity::G1 => 1,
            Continuity::C1 => 2,
            Continuity::G2 => 3,
            Continuity::C2 => 4,
        })
    }
}

impl From<ContinuityWire> for ferrocad_geom::Continuity {
    fn from(wire: ContinuityWire) -> Self {
        match wire.0 {
            0 => ferrocad_geom::Continuity::C0,
            1 => ferrocad_geom::Continuity::G1,
            2 => ferrocad_geom::Continuity::C1,
            3 => ferrocad_geom::Continuity::G2,
            _ => ferrocad_geom::Continuity::C2,
        }
    }
}

/// `Part.makeHelix` (pitch, height, radius, cone angle in degrees, handedness).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct HelixRequest {
    pub pitch: f64,
    pub height: f64,
    pub radius: f64,
    pub angle: f64,
    pub left: bool,
}

/// `Part.makeThread` (pitch, depth, height and radius).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ThreadRequest {
    pub pitch: f64,
    pub depth: f64,
    pub height: f64,
    pub radius: f64,
}

/// A variable-radius fillet (the shape, its edges and the two radii per edge).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilletVariableRequest {
    pub shape: u32,
    pub edges: Vec<u32>,
    pub start_radii: Vec<f64>,
    pub end_radii: Vec<f64>,
}

/// `Part.Face(surface, wires)` (an elementary surface and its bounding wires).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaceOnSurfaceRequest {
    pub surface: SurfaceSpecWire,
    pub wires: Vec<u32>,
}

/// `GeomSurface.toShape` (a surface and the parameter rectangle).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaceOnBandRequest {
    pub surface: SurfaceSpecWire,
    pub u1: f64,
    pub u2: f64,
    pub v1: f64,
    pub v2: f64,
}

/// An elementary surface to build a face on, in wire form.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SurfaceSpecWire {
    Plane {
        origin: [f64; 3],
        normal: [f64; 3],
        x_dir: [f64; 3],
        direct: bool,
    },
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        radius: f64,
        direct: bool,
    },
    Cone {
        origin: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        radius: f64,
        semi_angle: f64,
        direct: bool,
    },
    Sphere {
        center: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        radius: f64,
        direct: bool,
    },
    Torus {
        center: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
        direct: bool,
    },
}

impl From<&ferrocad_geom::SurfaceSpec> for SurfaceSpecWire {
    fn from(spec: &ferrocad_geom::SurfaceSpec) -> Self {
        use ferrocad_geom::SurfaceSpec;
        match spec {
            SurfaceSpec::Plane {
                origin,
                normal,
                x_dir,
                direct,
            } => SurfaceSpecWire::Plane {
                origin: arr(*origin),
                normal: arr(*normal),
                x_dir: arr(*x_dir),
                direct: *direct,
            },
            SurfaceSpec::Cylinder {
                origin,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceSpecWire::Cylinder {
                origin: arr(*origin),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                radius: *radius,
                direct: *direct,
            },
            SurfaceSpec::Cone {
                origin,
                axis,
                x_dir,
                radius,
                semi_angle,
                direct,
            } => SurfaceSpecWire::Cone {
                origin: arr(*origin),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                radius: *radius,
                semi_angle: *semi_angle,
                direct: *direct,
            },
            SurfaceSpec::Sphere {
                center,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceSpecWire::Sphere {
                center: arr(*center),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                radius: *radius,
                direct: *direct,
            },
            SurfaceSpec::Torus {
                center,
                axis,
                x_dir,
                major_radius,
                minor_radius,
                direct,
            } => SurfaceSpecWire::Torus {
                center: arr(*center),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                major_radius: *major_radius,
                minor_radius: *minor_radius,
                direct: *direct,
            },
        }
    }
}

impl From<SurfaceSpecWire> for ferrocad_geom::SurfaceSpec {
    fn from(spec: SurfaceSpecWire) -> Self {
        use ferrocad_geom::SurfaceSpec;
        match spec {
            SurfaceSpecWire::Plane {
                origin,
                normal,
                x_dir,
                direct,
            } => SurfaceSpec::Plane {
                origin: v3(origin),
                normal: v3(normal),
                x_dir: v3(x_dir),
                direct,
            },
            SurfaceSpecWire::Cylinder {
                origin,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceSpec::Cylinder {
                origin: v3(origin),
                axis: v3(axis),
                x_dir: v3(x_dir),
                radius,
                direct,
            },
            SurfaceSpecWire::Cone {
                origin,
                axis,
                x_dir,
                radius,
                semi_angle,
                direct,
            } => SurfaceSpec::Cone {
                origin: v3(origin),
                axis: v3(axis),
                x_dir: v3(x_dir),
                radius,
                semi_angle,
                direct,
            },
            SurfaceSpecWire::Sphere {
                center,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceSpec::Sphere {
                center: v3(center),
                axis: v3(axis),
                x_dir: v3(x_dir),
                radius,
                direct,
            },
            SurfaceSpecWire::Torus {
                center,
                axis,
                x_dir,
                major_radius,
                minor_radius,
                direct,
            } => SurfaceSpec::Torus {
                center: v3(center),
                axis: v3(axis),
                x_dir: v3(x_dir),
                major_radius,
                minor_radius,
                direct,
            },
        }
    }
}

/// A shape, the sub-shape kind name and an optional name to skip.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChildKindRequest {
    pub shape: u32,
    pub kind: String,
    pub avoid: Option<String>,
}

/// A NURBS curve and the edit to apply to it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BsplineEditRequest {
    pub curve: NurbsCurveWire,
    pub edit: BsplineEditWire,
}

/// `ShapeDistance`: the gap and the closest point on each shape.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ShapeDistanceWire {
    pub distance: f64,
    pub first: [f64; 3],
    pub second: [f64; 3],
}

/// `Shape.makeEvolved`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct EvolvedRequest {
    pub spine: u32,
    pub profile: u32,
    pub join: i32,
    pub axe_profile: bool,
    pub solid: bool,
    pub profile_on_spine: bool,
    pub tolerance: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompoundRequest {
    pub shapes: Vec<ShapeId>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct EqualRequest {
    pub a: u32,
    pub b: u32,
}

/// A curve parameter interval `(first, last)`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RangeWire {
    pub first: f64,
    pub last: f64,
}

/// A face's boundary in its surface's UV space.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct UvBoundsWire {
    pub u0: f64,
    pub u1: f64,
    pub v0: f64,
    pub v1: f64,
}

/// A shape plus one curve parameter.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct EdgeParameterRequest {
    pub edge: u32,
    pub t: f64,
}

/// A shape plus one curve parameter and a derivative order.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct EdgeDerivativeRequest {
    pub edge: u32,
    pub t: f64,
    pub order: i32,
}

/// An edge and the arc length/tolerance to invert.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct EdgeByLengthRequest {
    pub edge: u32,
    pub length: f64,
    pub tolerance: f64,
}

/// The full `GCPnts`-style edge discretization request.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct EdgeDiscretizeRequest {
    pub edge: u32,
    pub mode: i32,
    pub value: f64,
    pub curvature: f64,
    pub minimum: i32,
    pub first: f64,
    pub last: f64,
}

/// A face plus one surface parameter pair.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SurfaceParameterRequest {
    pub face: u32,
    pub u: f64,
    pub v: f64,
}

/// A face, a UV parameter and a derivative order.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct FaceDerivativeRequest {
    pub face: u32,
    pub u: f64,
    pub v: f64,
    pub order: i32,
}

/// A face and a 3D point on its surface.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SurfacePointRequest {
    pub face: u32,
    pub point: [f64; 3],
}

/// A pair of principal values (curvatures) or directions.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CurvatureWire {
    pub first: f64,
    pub second: f64,
}

/// The two first derivatives of a surface at a UV parameter.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct DerivativesWire {
    pub du: [f64; 3],
    pub dv: [f64; 3],
}

/// A UV parameter pair.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct UvWire {
    pub u: f64,
    pub v: f64,
}

/// Surface periodicity flags and their periods.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PeriodicityWire {
    pub u_periodic: bool,
    pub v_periodic: bool,
    pub u_period: f64,
    pub v_period: f64,
}

/// A 3D point.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PointWire(pub [f64; 3]);

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ExtrudeRequest {
    pub shape: u32,
    pub direction: [f64; 3],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct OptimalBoundsRequest {
    pub shape: u32,
    pub use_triangulation: bool,
    pub use_tolerance: bool,
}

/// Principal moments, principal axes and radii of gyration.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PrincipalPropertiesWire {
    pub symmetry_axis: bool,
    pub symmetry_point: bool,
    pub moments: [f64; 3],
    pub axes: [[f64; 3]; 3],
    pub radius_of_gyration: [f64; 3],
}

impl From<&ferrocad_geom::PrincipalProperties> for PrincipalPropertiesWire {
    fn from(props: &ferrocad_geom::PrincipalProperties) -> Self {
        Self {
            symmetry_axis: props.symmetry_axis,
            symmetry_point: props.symmetry_point,
            moments: [props.moments.0, props.moments.1, props.moments.2],
            axes: [arr(props.axes.0), arr(props.axes.1), arr(props.axes.2)],
            radius_of_gyration: [
                props.radius_of_gyration.0,
                props.radius_of_gyration.1,
                props.radius_of_gyration.2,
            ],
        }
    }
}

impl From<PrincipalPropertiesWire> for ferrocad_geom::PrincipalProperties {
    fn from(wire: PrincipalPropertiesWire) -> Self {
        Self {
            symmetry_axis: wire.symmetry_axis,
            symmetry_point: wire.symmetry_point,
            moments: (wire.moments[0], wire.moments[1], wire.moments[2]),
            axes: (v3(wire.axes[0]), v3(wire.axes[1]), v3(wire.axes[2])),
            radius_of_gyration: (
                wire.radius_of_gyration[0],
                wire.radius_of_gyration[1],
                wire.radius_of_gyration[2],
            ),
        }
    }
}

/// A face's elementary surface description, in wire form.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SurfaceDataWire {
    Plane {
        origin: [f64; 3],
        x_dir: [f64; 3],
        y_dir: [f64; 3],
        normal: [f64; 3],
    },
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        radius: f64,
        direct: bool,
    },
    Sphere {
        center: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        radius: f64,
        direct: bool,
    },
    Cone {
        origin: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        radius: f64,
        semi_angle: f64,
        direct: bool,
    },
    Torus {
        center: [f64; 3],
        axis: [f64; 3],
        x_dir: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
        direct: bool,
    },
    Other {
        type_id: String,
    },
}

impl From<&ferrocad_geom::SurfaceData> for SurfaceDataWire {
    fn from(data: &ferrocad_geom::SurfaceData) -> Self {
        match data {
            ferrocad_geom::SurfaceData::Plane {
                origin,
                x_dir,
                y_dir,
                normal,
            } => SurfaceDataWire::Plane {
                origin: arr(*origin),
                x_dir: arr(*x_dir),
                y_dir: arr(*y_dir),
                normal: arr(*normal),
            },
            ferrocad_geom::SurfaceData::Cylinder {
                origin,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceDataWire::Cylinder {
                origin: arr(*origin),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                radius: *radius,
                direct: *direct,
            },
            ferrocad_geom::SurfaceData::Sphere {
                center,
                axis,
                x_dir,
                radius,
                direct,
            } => SurfaceDataWire::Sphere {
                center: arr(*center),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                radius: *radius,
                direct: *direct,
            },
            ferrocad_geom::SurfaceData::Cone {
                origin,
                axis,
                x_dir,
                radius,
                semi_angle,
                direct,
            } => SurfaceDataWire::Cone {
                origin: arr(*origin),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                radius: *radius,
                semi_angle: *semi_angle,
                direct: *direct,
            },
            ferrocad_geom::SurfaceData::Torus {
                center,
                axis,
                x_dir,
                major_radius,
                minor_radius,
                direct,
            } => SurfaceDataWire::Torus {
                center: arr(*center),
                axis: arr(*axis),
                x_dir: arr(*x_dir),
                major_radius: *major_radius,
                minor_radius: *minor_radius,
                direct: *direct,
            },
            ferrocad_geom::SurfaceData::Other { type_id } => SurfaceDataWire::Other {
                type_id: type_id.clone(),
            },
        }
    }
}

impl From<SurfaceDataWire> for ferrocad_geom::SurfaceData {
    fn from(wire: SurfaceDataWire) -> Self {
        match wire {
            SurfaceDataWire::Plane {
                origin,
                x_dir,
                y_dir,
                normal,
            } => ferrocad_geom::SurfaceData::Plane {
                origin: v3(origin),
                x_dir: v3(x_dir),
                y_dir: v3(y_dir),
                normal: v3(normal),
            },
            SurfaceDataWire::Cylinder {
                origin,
                axis,
                x_dir,
                radius,
                direct,
            } => ferrocad_geom::SurfaceData::Cylinder {
                origin: v3(origin),
                axis: v3(axis),
                x_dir: v3(x_dir),
                radius,
                direct,
            },
            SurfaceDataWire::Sphere {
                center,
                axis,
                x_dir,
                radius,
                direct,
            } => ferrocad_geom::SurfaceData::Sphere {
                center: v3(center),
                axis: v3(axis),
                x_dir: v3(x_dir),
                radius,
                direct,
            },
            SurfaceDataWire::Cone {
                origin,
                axis,
                x_dir,
                radius,
                semi_angle,
                direct,
            } => ferrocad_geom::SurfaceData::Cone {
                origin: v3(origin),
                axis: v3(axis),
                x_dir: v3(x_dir),
                radius,
                semi_angle,
                direct,
            },
            SurfaceDataWire::Torus {
                center,
                axis,
                x_dir,
                major_radius,
                minor_radius,
                direct,
            } => ferrocad_geom::SurfaceData::Torus {
                center: v3(center),
                axis: v3(axis),
                x_dir: v3(x_dir),
                major_radius,
                minor_radius,
                direct,
            },
            SurfaceDataWire::Other { type_id } => ferrocad_geom::SurfaceData::Other { type_id },
        }
    }
}

/// The analytic curve behind an edge, in wire form (a tagged union of the
/// `ferrocad_curves` primitives). Arc variants flatten their basis curve.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum CurveWire {
    Line {
        origin: [f64; 3],
        direction: [f64; 3],
    },
    LineSegment {
        start: [f64; 3],
        end: [f64; 3],
    },
    Circle {
        center: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        radius: f64,
    },
    Arc {
        center: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        radius: f64,
        first: f64,
        last: f64,
    },
    Ellipse {
        center: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
    },
    EllipticalArc {
        center: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
        first: f64,
        last: f64,
    },
    Hyperbola {
        center: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
    },
    ArcOfHyperbola {
        center: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
        first: f64,
        last: f64,
    },
    Parabola {
        vertex: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        focal: f64,
    },
    ArcOfParabola {
        vertex: [f64; 3],
        normal: [f64; 3],
        x_axis: [f64; 3],
        focal: f64,
        first: f64,
        last: f64,
    },
    Bezier {
        poles: Vec<[f64; 3]>,
        weights: Vec<f64>,
        first: f64,
        last: f64,
    },
    BSpline {
        degree: i32,
        knots: Vec<f64>,
        mults: Vec<i32>,
        poles: Vec<[f64; 3]>,
        weights: Vec<f64>,
        periodic: bool,
    },
    Offset {
        basis: Box<CurveWire>,
        offset: f64,
        direction: [f64; 3],
        first: f64,
        last: f64,
    },
}

fn v3(point: [f64; 3]) -> Vector3 {
    Vector3::new(point[0], point[1], point[2])
}

fn arr(point: Vector3) -> [f64; 3] {
    [point.x, point.y, point.z]
}

fn curve_invalid(_: CurveError) -> WireError {
    WireError("invalid curve parameters")
}

fn pole_arr(pole: &Vector3) -> [f64; 3] {
    arr(*pole)
}

impl From<&EdgeCurve> for CurveWire {
    fn from(curve: &EdgeCurve) -> Self {
        match curve {
            EdgeCurve::Line(line) => CurveWire::Line {
                origin: arr(line.origin()),
                direction: arr(line.direction()),
            },
            EdgeCurve::LineSegment(segment) => CurveWire::LineSegment {
                start: arr(segment.start()),
                end: arr(segment.end()),
            },
            EdgeCurve::Circle(circle) => CurveWire::Circle {
                center: arr(circle.center()),
                normal: arr(circle.normal()),
                x_axis: arr(circle.x_axis()),
                radius: circle.radius(),
            },
            EdgeCurve::Arc(arc) => {
                let circle = arc.circle();
                CurveWire::Arc {
                    center: arr(circle.center()),
                    normal: arr(circle.normal()),
                    x_axis: arr(circle.x_axis()),
                    radius: circle.radius(),
                    first: arc.first(),
                    last: arc.last(),
                }
            }
            EdgeCurve::Ellipse(ellipse) => CurveWire::Ellipse {
                center: arr(ellipse.center()),
                normal: arr(ellipse.normal()),
                x_axis: arr(ellipse.x_axis()),
                major_radius: ellipse.major_radius(),
                minor_radius: ellipse.minor_radius(),
            },
            EdgeCurve::EllipticalArc(arc) => {
                let ellipse = arc.ellipse();
                CurveWire::EllipticalArc {
                    center: arr(ellipse.center()),
                    normal: arr(ellipse.normal()),
                    x_axis: arr(ellipse.x_axis()),
                    major_radius: ellipse.major_radius(),
                    minor_radius: ellipse.minor_radius(),
                    first: arc.first(),
                    last: arc.last(),
                }
            }
            EdgeCurve::Hyperbola(hyperbola) => CurveWire::Hyperbola {
                center: arr(hyperbola.center()),
                normal: arr(hyperbola.normal()),
                x_axis: arr(hyperbola.x_axis()),
                major_radius: hyperbola.major_radius(),
                minor_radius: hyperbola.minor_radius(),
            },
            EdgeCurve::ArcOfHyperbola(arc) => {
                let hyperbola = arc.hyperbola();
                CurveWire::ArcOfHyperbola {
                    center: arr(hyperbola.center()),
                    normal: arr(hyperbola.normal()),
                    x_axis: arr(hyperbola.x_axis()),
                    major_radius: hyperbola.major_radius(),
                    minor_radius: hyperbola.minor_radius(),
                    first: arc.first(),
                    last: arc.last(),
                }
            }
            EdgeCurve::Parabola(parabola) => CurveWire::Parabola {
                vertex: arr(parabola.vertex()),
                normal: arr(parabola.normal()),
                x_axis: arr(parabola.x_axis()),
                focal: parabola.focal(),
            },
            EdgeCurve::ArcOfParabola(arc) => {
                let parabola = arc.parabola();
                CurveWire::ArcOfParabola {
                    vertex: arr(parabola.vertex()),
                    normal: arr(parabola.normal()),
                    x_axis: arr(parabola.x_axis()),
                    focal: parabola.focal(),
                    first: arc.first(),
                    last: arc.last(),
                }
            }
            EdgeCurve::BezierCurve(bezier) => CurveWire::Bezier {
                poles: bezier.poles().iter().map(pole_arr).collect(),
                weights: bezier.weights().to_vec(),
                first: bezier.first(),
                last: bezier.last(),
            },
            EdgeCurve::BSplineCurve(nurbs) => CurveWire::BSpline {
                degree: nurbs.degree(),
                knots: nurbs.knots().to_vec(),
                mults: nurbs.mults().to_vec(),
                poles: nurbs.poles().iter().map(pole_arr).collect(),
                weights: nurbs.weights().to_vec(),
                periodic: nurbs.is_periodic(),
            },
            EdgeCurve::OffsetCurve(offset) => CurveWire::Offset {
                basis: Box::new(CurveWire::from(offset.basis())),
                offset: offset.offset(),
                direction: arr(offset.direction()),
                first: offset.first(),
                last: offset.last(),
            },
        }
    }
}

impl TryFrom<CurveWire> for EdgeCurve {
    type Error = WireError;

    fn try_from(wire: CurveWire) -> Result<Self, WireError> {
        Ok(match wire {
            CurveWire::Line { origin, direction } => {
                EdgeCurve::Line(Line::new(v3(origin), v3(direction)).map_err(curve_invalid)?)
            }
            CurveWire::LineSegment { start, end } => {
                EdgeCurve::LineSegment(LineSegment::new(v3(start), v3(end)).map_err(curve_invalid)?)
            }
            CurveWire::Circle {
                center,
                normal,
                x_axis,
                radius,
            } => EdgeCurve::Circle(
                Circle::with_axis(v3(center), v3(normal), v3(x_axis), radius)
                    .map_err(curve_invalid)?,
            ),
            CurveWire::Arc {
                center,
                normal,
                x_axis,
                radius,
                first,
                last,
            } => {
                let circle = Circle::with_axis(v3(center), v3(normal), v3(x_axis), radius)
                    .map_err(curve_invalid)?;
                EdgeCurve::Arc(Arc::new(circle, first, last).map_err(curve_invalid)?)
            }
            CurveWire::Ellipse {
                center,
                normal,
                x_axis,
                major_radius,
                minor_radius,
            } => EdgeCurve::Ellipse(
                Ellipse::with_axis(
                    v3(center),
                    v3(normal),
                    v3(x_axis),
                    major_radius,
                    minor_radius,
                )
                .map_err(curve_invalid)?,
            ),
            CurveWire::EllipticalArc {
                center,
                normal,
                x_axis,
                major_radius,
                minor_radius,
                first,
                last,
            } => {
                let ellipse = Ellipse::with_axis(
                    v3(center),
                    v3(normal),
                    v3(x_axis),
                    major_radius,
                    minor_radius,
                )
                .map_err(curve_invalid)?;
                EdgeCurve::EllipticalArc(
                    EllipticalArc::new(ellipse, first, last).map_err(curve_invalid)?,
                )
            }
            CurveWire::Hyperbola {
                center,
                normal,
                x_axis,
                major_radius,
                minor_radius,
            } => EdgeCurve::Hyperbola(
                Hyperbola::with_axis(
                    v3(center),
                    v3(normal),
                    v3(x_axis),
                    major_radius,
                    minor_radius,
                )
                .map_err(curve_invalid)?,
            ),
            CurveWire::ArcOfHyperbola {
                center,
                normal,
                x_axis,
                major_radius,
                minor_radius,
                first,
                last,
            } => {
                let hyperbola = Hyperbola::with_axis(
                    v3(center),
                    v3(normal),
                    v3(x_axis),
                    major_radius,
                    minor_radius,
                )
                .map_err(curve_invalid)?;
                EdgeCurve::ArcOfHyperbola(
                    ArcOfHyperbola::new(hyperbola, first, last).map_err(curve_invalid)?,
                )
            }
            CurveWire::Parabola {
                vertex,
                normal,
                x_axis,
                focal,
            } => EdgeCurve::Parabola(
                Parabola::with_axis(v3(vertex), v3(normal), v3(x_axis), focal)
                    .map_err(curve_invalid)?,
            ),
            CurveWire::ArcOfParabola {
                vertex,
                normal,
                x_axis,
                focal,
                first,
                last,
            } => {
                let parabola = Parabola::with_axis(v3(vertex), v3(normal), v3(x_axis), focal)
                    .map_err(curve_invalid)?;
                EdgeCurve::ArcOfParabola(
                    ArcOfParabola::new(parabola, first, last).map_err(curve_invalid)?,
                )
            }
            CurveWire::Bezier {
                poles,
                weights,
                first,
                last,
            } => EdgeCurve::BezierCurve(
                BezierCurve::with_range(poles.into_iter().map(v3).collect(), weights, first, last)
                    .map_err(curve_invalid)?,
            ),
            CurveWire::BSpline {
                degree,
                knots,
                mults,
                poles,
                weights,
                periodic,
            } => {
                let poles: Vec<Vector3> = poles.into_iter().map(v3).collect();
                let nurbs = if periodic {
                    NurbsCurve::new_periodic(degree, knots, mults, poles, weights)
                } else {
                    NurbsCurve::new(degree, knots, mults, poles, weights)
                }
                .map_err(curve_invalid)?;
                EdgeCurve::BSplineCurve(nurbs)
            }
            CurveWire::Offset {
                basis,
                offset,
                direction,
                first,
                last,
            } => {
                let basis = EdgeCurve::try_from(*basis)?;
                EdgeCurve::OffsetCurve(
                    OffsetCurve::new(basis, offset, v3(direction), first, last)
                        .map_err(curve_invalid)?,
                )
            }
        })
    }
}

/// Implement [`WireCodec`] for a `serde` DTO via `postcard`.
///
/// `postcard` frames the whole body, so there is no nested length prefix; a
/// decoder rejects trailing bytes explicitly.
macro_rules! postcard_codec {
    ($($ty:ty),* $(,)?) => {
        $(
            impl WireEncode for $ty {
                fn encode(&self) -> Vec<u8> {
                    postcard::to_allocvec(self)
                        .expect("postcard encoding of a fixed DTO cannot fail")
                }
            }

            impl WireDecode for $ty {
                fn decode(bytes: &[u8]) -> Result<Self, WireError> {
                    let (value, rest) = postcard::take_from_bytes(bytes)
                        .map_err(|_| WireError("malformed postcard payload"))?;
                    if !rest.is_empty() {
                        return Err(WireError("trailing bytes"));
                    }
                    Ok(value)
                }
            }
        )*
    };
}

postcard_codec!(
    ShapeId,
    MakeBoxRequest,
    BinaryRequest,
    PlaceRequest,
    TransformRequest,
    PlacementWire,
    FilletRequest,
    ResolveRequest,
    ElementsRequest,
    ElementWire,
    Vec<ElementWire>,
    TessellateRequest,
    MassPropertiesWire,
    BoundsWire,
    InertiaWire,
    MomentsWire,
    ElementKindWire,
    bool,
    f64,
    u64,
    Vec<ShapeId>,
    SubShapeCountRequest,
    SphereRequest,
    CylinderRequest,
    ConeRequest,
    VertexRequest,
    CompoundRequest,
    ShapeListRequest,
    SewRequest,
    ConnectEdgesRequest,
    MakeWiresRequest,
    TransformGeometryRequest,
    FixShapeRequest,
    ShapeAndListRequest,
    OffsetRequest,
    Offset2dRequest,
    ThicknessRequest,
    ProjectShapeRequest,
    RemoveInternalRequest,
    ShapeBoolWire,
    SplitEdgeRequest,
    ReplaceRequest,
    OrientationRequest,
    SliceRequest,
    LoftRequest,
    PipeRequest,
    EvolvedRequest,
    ShapeDeflectionRequest,
    ShapeDistanceWire,
    ToleranceKindWire,
    GlobalToleranceRequest,
    ToleranceWindowRequest,
    ToleranceOverRequest,
    FixToleranceRequest,
    IsInsideRequest,
    PointsRequest,
    PolesRequest,
    GridRequest,
    BsplineSurfaceWire,
    Bspline2dWire,
    NurbsCurveWire,
    BsplineEditWire,
    BsplineEditRequest,
    RevolveRequest,
    ChamferRequest,
    ReplaceManyRequest,
    KindRequest,
    ChildKindRequest,
    GeneralFuseRequest,
    GeneralFuseWire,
    SplitShapeRequest,
    SplitShapeWire,
    MeshRequest,
    AncestorsRequest,
    ContinuityRequest,
    ContinuityWire,
    HelixRequest,
    ThreadRequest,
    FilletVariableRequest,
    FaceOnSurfaceRequest,
    FaceOnBandRequest,
    SurfaceSpecWire,
    Option<ContinuityWire>,
    Option<Bspline2dWire>,
    EqualRequest,
    RangeWire,
    UvBoundsWire,
    EdgeParameterRequest,
    EdgeDerivativeRequest,
    EdgeByLengthRequest,
    EdgeDiscretizeRequest,
    SurfaceParameterRequest,
    FaceDerivativeRequest,
    SurfacePointRequest,
    CurvatureWire,
    DerivativesWire,
    UvWire,
    PeriodicityWire,
    Vec<PointWire>,
    Vec<UvWire>,
    PointWire,
    ExtrudeRequest,
    OptimalBoundsRequest,
    Option<ShapeId>,
    Option<MassPropertiesWire>,
    Option<BoundsWire>,
    Option<MomentsWire>,
    Option<InertiaWire>,
    Option<ElementKindWire>,
    Option<PointWire>,
    String,
    Option<String>,
    PrincipalPropertiesWire,
    SurfaceDataWire,
    CurveWire,
    Option<PrincipalPropertiesWire>,
    Option<SurfaceDataWire>,
);

// Wire → neutral conversions, so hosts need no bespoke decoders.
impl From<BoundsWire> for (Vector3, Vector3) {
    fn from(bounds: BoundsWire) -> Self {
        (
            Vector3::new(bounds.min[0], bounds.min[1], bounds.min[2]),
            Vector3::new(bounds.max[0], bounds.max[1], bounds.max[2]),
        )
    }
}

impl From<MassPropertiesWire> for ferrocad_geom::MassProperties {
    fn from(mass: MassPropertiesWire) -> Self {
        ferrocad_geom::MassProperties {
            length: mass.length,
            area: mass.area,
            volume: mass.volume,
            center_of_mass: Vector3::new(mass.center[0], mass.center[1], mass.center[2]),
        }
    }
}

impl From<InertiaWire> for Matrix4 {
    fn from(inertia: InertiaWire) -> Self {
        Matrix4 { m: inertia.m }
    }
}

impl From<MomentsWire> for [f64; 3] {
    fn from(moments: MomentsWire) -> Self {
        moments.0
    }
}

/// An empty body (internal ops that carry no request or response).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Empty;

impl WireEncode for Empty {
    fn encode(&self) -> Vec<u8> {
        Vec::new()
    }
}

impl WireDecode for Empty {
    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.is_empty() {
            Ok(Empty)
        } else {
            Err(WireError("unexpected trailing bytes"))
        }
    }
}

/// A raw byte body, passed through untouched (BRep / STEP).
#[derive(Clone, Debug)]
pub struct RawBytes(pub Vec<u8>);

impl WireEncode for RawBytes {
    fn encode(&self) -> Vec<u8> {
        self.0.clone()
    }
}

impl WireDecode for RawBytes {
    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        Ok(RawBytes(bytes.to_vec()))
    }
}

/// The ping response: the guest's [`ABI_VERSION`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version(pub u8);

impl WireEncode for Version {
    fn encode(&self) -> Vec<u8> {
        vec![self.0]
    }
}

impl WireDecode for Version {
    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        let mut reader = Reader::new(bytes);
        let version = reader.u8()?;
        reader.finish()?;
        Ok(Version(version))
    }
}

/// A tessellation wrapped so it uses the hardened raw codec, not `postcard`.
#[derive(Clone, Debug)]
pub struct Mesh(pub Tessellation);

impl WireEncode for Mesh {
    fn encode(&self) -> Vec<u8> {
        encode_tessellation(&self.0)
    }
}

impl WireDecode for Mesh {
    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        decode_tessellation(bytes).map(Mesh)
    }
}

/// Pack a guest buffer as `(ptr << 32) | len`.
pub const fn pack(ptr: u32, len: u32) -> u64 {
    ((ptr as u64) << 32) | (len as u64)
}

/// Unpack a buffer produced by [`pack`].
pub const fn unpack(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xffff_ffff) as u32)
}

/// Wrap a successful response body.
pub fn ok(body: &[u8]) -> Vec<u8> {
    let mut response = Vec::with_capacity(body.len() + 1);
    response.push(STATUS_OK);
    response.extend_from_slice(body);
    response
}

/// Wrap a kernel error message.
pub fn error(message: &str) -> Vec<u8> {
    let mut response = Vec::with_capacity(message.len() + 1);
    response.push(STATUS_ERROR);
    response.extend_from_slice(message.as_bytes());
    response
}

/// Wrap an unknown-opcode response.
///
/// Distinct from [`error`] so the host can report a missing op as
/// [`ferrocad_geom::UnsupportedOperation`] rather than a kernel failure. This
/// is what makes a newer host calling an older `.wasm` degrade cleanly.
pub fn unsupported() -> Vec<u8> {
    vec![STATUS_UNSUPPORTED]
}

/// A malformed request or response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireError(pub &'static str);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for WireError {}

/// Builds an op request or an op response body.
///
/// Only the tessellation raw codec still uses this; standard ops go through
/// `postcard` via [`WireCodec`].
#[derive(Default)]
pub(crate) struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn f32(&mut self, value: f32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn string(&mut self, value: &str) -> &mut Self {
        self.u32(value.len() as u32);
        self.bytes.extend_from_slice(value.as_bytes());
        self
    }

    pub fn u32_list(&mut self, values: &[u32]) -> &mut Self {
        self.u32(values.len() as u32);
        for value in values {
            self.u32(*value);
        }
        self
    }

    pub fn f32x3_list(&mut self, values: &[[f32; 3]]) -> &mut Self {
        self.u32(values.len() as u32);
        for value in values {
            self.f32(value[0]).f32(value[1]).f32(value[2]);
        }
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Reads an op request or an op response body.
///
/// Hardened against a corrupt or hostile guest: every length prefix is checked
/// against the remaining bytes before any allocation, and [`Reader::finish`]
/// rejects trailing bytes.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    /// Reject trailing bytes: the body must have been consumed exactly.
    pub fn finish(self) -> Result<(), WireError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(WireError("trailing bytes"))
        }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(WireError("truncated request"))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Reject a claimed element count that cannot fit in the remaining bytes.
    fn check_len(&self, len: usize, element_size: usize) -> Result<(), WireError> {
        if len > self.remaining() / element_size {
            return Err(WireError("length exceeds buffer"));
        }
        Ok(())
    }

    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }

    pub fn u32(&mut self) -> Result<u32, WireError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn f32(&mut self) -> Result<f32, WireError> {
        let bytes = self.take(4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn string(&mut self) -> Result<String, WireError> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| WireError("invalid UTF-8 string"))
    }

    pub fn u32_list(&mut self) -> Result<Vec<u32>, WireError> {
        let len = self.u32()? as usize;
        self.check_len(len, 4)?;
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push(self.u32()?);
        }
        Ok(values)
    }

    pub fn f32x3_list(&mut self) -> Result<Vec<[f32; 3]>, WireError> {
        let len = self.u32()? as usize;
        self.check_len(len, 12)?;
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push([self.f32()?, self.f32()?, self.f32()?]);
        }
        Ok(values)
    }
}

/// Encode a tessellation for [`Mesh`] using the raw, length-prefixed codec.
///
/// The body is destructured so adding a field to [`Tessellation`] is a compile
/// error here rather than a silently dropped value on the wire.
pub fn encode_tessellation(tessellation: &Tessellation) -> Vec<u8> {
    let Tessellation {
        positions,
        normals,
        triangles,
        triangle_parts,
        edges,
        segment_parts,
        vertices,
        vertex_parts,
        parts,
    } = tessellation;
    let mut writer = Writer::new();
    writer
        .f32x3_list(positions)
        .f32x3_list(normals)
        .u32_list(triangles)
        .u32_list(triangle_parts)
        .u32_list(edges)
        .u32_list(segment_parts)
        .u32_list(vertices)
        .u32_list(vertex_parts);
    writer.u32(parts.len() as u32);
    for part in parts {
        writer.string(part);
    }
    writer.finish()
}

/// Decode the body [`encode_tessellation`] produced.
///
/// Every list length is validated against the remaining buffer, and trailing
/// bytes are rejected.
pub fn decode_tessellation(bytes: &[u8]) -> Result<Tessellation, WireError> {
    let mut reader = Reader::new(bytes);
    let positions = reader.f32x3_list()?;
    let normals = reader.f32x3_list()?;
    let triangles = reader.u32_list()?;
    let triangle_parts = reader.u32_list()?;
    let edges = reader.u32_list()?;
    let segment_parts = reader.u32_list()?;
    let vertices = reader.u32_list()?;
    let vertex_parts = reader.u32_list()?;
    let part_count = reader.u32()? as usize;
    reader.check_len(part_count, 4)?;
    let mut parts = Vec::with_capacity(part_count);
    for _ in 0..part_count {
        parts.push(reader.string()?);
    }
    reader.finish()?;
    Ok(Tessellation {
        positions,
        normals,
        triangles,
        triangle_parts,
        edges,
        segment_parts,
        vertices,
        vertex_parts,
        parts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_is_well_formed() {
        use std::collections::BTreeSet;

        let mut codes = BTreeSet::new();
        let mut names = BTreeSet::new();
        for op in Op::ALL {
            assert!(codes.insert(op.code()), "duplicate opcode {}", op.code());
            assert_eq!(Op::from_u32(op.code()), Some(*op));
            assert!(names.insert(op.name()), "duplicate name {}", op.name());
            match op.kind() {
                OpKind::Trait => assert_eq!(op.method(), Some(op.name())),
                OpKind::Internal => assert_eq!(op.method(), None),
            }
        }

        // The opcode is a compile-time hash of the wire name, not a hand number.
        assert_eq!(Op::MakeBox.code(), op_id("make_box"));
        assert_eq!(Op::MakeBox.method(), Some("make_box"));
        assert_eq!(Op::Ping.kind(), OpKind::Internal);
        assert_eq!(Op::DropShape.kind(), OpKind::Internal);

        // KernelOp ids agree with the enum discriminants.
        assert_eq!(<MakeBox as KernelOp>::ID, Op::MakeBox.code());
        assert_eq!(<MassProperties as KernelOp>::ID, Op::MassProperties.code());
    }

    #[test]
    fn round_trips_a_tessellation() {
        let tessellation = Tessellation {
            positions: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            normals: vec![[0.0, 0.0, 1.0]],
            triangles: vec![0, 1, 0],
            triangle_parts: vec![7],
            edges: vec![0, 1],
            segment_parts: vec![3],
            vertices: vec![0, 1],
            vertex_parts: vec![1, 2],
            parts: vec!["Face1".to_string(), "Edge3".to_string()],
        };
        let bytes = Mesh(tessellation.clone()).encode();
        assert_eq!(Mesh::decode(&bytes).unwrap().0, tessellation);
    }

    #[test]
    fn round_trips_a_fillet_request() {
        let request = FilletRequest {
            shape: 7,
            edges: vec!["Edge1".to_string(), "Edge2".to_string()],
            radius: 2.5,
        };
        let bytes = request.encode();
        let decoded = FilletRequest::decode(&bytes).unwrap();
        assert_eq!(decoded.shape, 7);
        assert_eq!(decoded.edges, request.edges);
        assert_eq!(decoded.radius, 2.5);
    }

    #[test]
    fn packs_and_unpacks() {
        assert_eq!(unpack(pack(0x1234_5678, 0x9abc)), (0x1234_5678, 0x9abc));
    }

    #[test]
    fn round_trips_a_placement() {
        let placement = Placement {
            base: Vector3::new(1.0, 2.0, 3.0),
            rotation: Rotation {
                q: [0.0, 0.0, 0.0, 1.0],
                raw_axis: Some(Vector3::new(0.0, 0.0, 1.0)),
            },
        };
        let bytes = PlacementWire::from_placement(&placement).encode();
        let decoded = PlacementWire::decode(&bytes).unwrap().to_placement();
        assert_eq!(decoded.base, placement.base);
        assert_eq!(decoded.rotation.q, placement.rotation.q);
        assert_eq!(decoded.rotation.raw_axis, placement.rotation.raw_axis);
    }

    #[test]
    fn rejects_a_truncated_request() {
        let mut reader = Reader::new(&[1, 2]);
        assert_eq!(reader.u32(), Err(WireError("truncated request")));
    }

    #[test]
    fn rejects_a_list_length_that_exceeds_the_buffer() {
        // A fabricated element count must not drive an allocation.
        let bytes = u32::MAX.to_le_bytes();
        let mut reader = Reader::new(&bytes);
        assert_eq!(reader.u32_list(), Err(WireError("length exceeds buffer")));
    }

    #[test]
    fn rejects_trailing_bytes() {
        assert_eq!(Version::decode(&[1, 2]), Err(WireError("trailing bytes")));
        assert_eq!(
            Empty::decode(&[0]),
            Err(WireError("unexpected trailing bytes"))
        );
    }
}
