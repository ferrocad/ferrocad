//! # FerroCAD geometry seam (`ferrocad_geom`)
//!
//! The kernel-independent vocabulary for geometry, so the document, persistence,
//! expression and recompute layers can be written and tested **now**, without a
//! geometry kernel, and gain one later without touching them.
//!
//! It provides four things:
//!
//! - [`Shape`] — an opaque, cheap-to-clone handle to a kernel shape. The kernel owns
//!   the data; Rust owns the handle.
//! - [`History`], [`ElementRef`] and [`ElementMap`] — what an operation did, in the
//!   kernel's own terms, and the stable-name registry derived from it. These are
//!   re-exports of the payload-generic vocabulary in [`ferrocad_lineage`],
//!   specialised to [`Shape`].
//! - [`Lineage`], [`ReverseMap`], [`MapVersion`] and [`NamePolicy`] — the naming
//!   layer: provenance accumulated over successive histories, its inverse view, and
//!   the versioned rules that turn elements into names. [`Lineage`] is specialised
//!   to [`Shape`]; the others carry no payload and are re-exported as themselves.
//! - [`ElementId`], [`OperandId`] and [`Provenance`] — the identity an operation
//!   reports for its inputs (operand, kind and 1-based ordinal), independent of the
//!   positional name it also reports.
//! - [`Tessellation`], [`ElementKind`] and [`SelectionRef`] — the display mesh with
//!   per-primitive sub-element ids, and the neutral vocabulary a viewport or a
//!   workbench needs to turn a pick into a topology reference.
//! - [`tangent_chain`] — the smooth edge chain a fillet or chamfer applies to.
//! - [`GeometryBackend`] — the trait a kernel implements (OCCT, or [`NullBackend`]).
//!
//! This crate depends on [`ferrocad_types`] for values such as [`Placement`], on
//! [`ferrocad_curves`] for edge curves, and on [`ferrocad_lineage`] for the
//! provenance vocabulary, and on nothing else. It is the boundary OCCT must sit
//! *behind*: no crate below the
//! application depends on the kernel, and `ferrocad_core` stays a leaf (see
//! `docs/developer/architecture/occt-integration.md`).
//!
//! # Example
//!
//! ```
//! use ferrocad_geom::{GeometryBackend, NullBackend};
//!
//! let backend = NullBackend;
//! let a = backend.make_box(10.0, 10.0, 10.0).unwrap();
//! let b = backend.make_box(10.0, 10.0, 10.0).unwrap();
//! let result = backend.fuse(&a, &b, 0.0).unwrap();
//! assert!(result.history.is_empty()); // the null backend invents no lineage
//! ```

pub mod lineage_store;
mod tessellation_wire;

pub use tessellation_wire::{TessellationError, decode_tessellation, encode_tessellation};

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use ferrocad_types::{Matrix4, Placement, Vector3};

use ferrocad_curves::EdgeCurve;

// ---------------------------------------------------------------------------
// SurfaceData
// ---------------------------------------------------------------------------

/// The elementary description of a face's backing surface (`Face.Surface`).
///
/// The analytic variants carry the frame the backend's surface evaluator uses, so
/// a point's parameters computed from the frame round-trip through
/// `face_value_at`. `Other` keeps only the FreeCAD type id for surfaces this
/// slice does not classify (a B-spline, a surface of revolution, …).
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceData {
    /// A plane: `point = origin + u * x_dir + v * y_dir`.
    Plane {
        origin: Vector3,
        x_dir: Vector3,
        y_dir: Vector3,
        normal: Vector3,
    },
    /// A cylinder: `point = origin + radius * (cos(u) * x_dir + sin(u) * y_dir)
    /// + v * axis`, with `y_dir = axis × x_dir` for a direct frame and
    /// `x_dir × axis` for an indirect one (`direct`).
    Cylinder {
        origin: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        radius: f64,
        direct: bool,
    },
    /// A sphere: `point = center + radius * (cos(v) * (cos(u) * x_dir
    /// + sin(u) * y_dir) + sin(v) * axis)`, with the same `direct` rule for
    /// `y_dir` as [`Cylinder`](Self::Cylinder).
    Sphere {
        center: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        radius: f64,
        direct: bool,
    },
    /// A cone: OCCT's parameterisation, `point = origin + (radius + v *
    /// sin(semi_angle)) * (cos(u) * x_dir + sin(u) * y_dir) + v *
    /// cos(semi_angle) * axis`, with `y_dir = axis × x_dir`. `v` is the slant
    /// distance along the surface, as `Geom_ConicalSurface` defines it. The
    /// origin is the point on the axis where the radius is `radius` (OCCT's
    /// `gp_Cone` reference plane), not the apex.
    Cone {
        origin: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        radius: f64,
        semi_angle: f64,
        direct: bool,
    },
    /// A torus: `point = center + (major_radius + minor_radius * cos(v)) *
    /// (cos(u) * x_dir + sin(u) * y_dir) + minor_radius * sin(v) * axis`, with
    /// the same `direct` rule for `y_dir` as [`Cylinder`](Self::Cylinder).
    Torus {
        center: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        major_radius: f64,
        minor_radius: f64,
        direct: bool,
    },
    /// Any other surface, identified only by its FreeCAD type id.
    Other { type_id: String },
}

/// An elementary surface to build a face on (`Part.Face(surface, wires)`).
///
/// This is the construction-side counterpart of [`SurfaceData`]: the Python
/// surface objects describe their surface with these parameters, and the backend
/// turns them into its own surface handle before bounding it with wires.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceSpec {
    /// The plane through `origin` with `normal` and in-plane `u` direction `x_dir`.
    Plane {
        origin: Vector3,
        normal: Vector3,
        x_dir: Vector3,
        direct: bool,
    },
    /// The cylinder of `radius` about the axis through `origin` along `axis`.
    Cylinder {
        origin: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        radius: f64,
        direct: bool,
    },
    /// The cone of `radius` at `origin`, opening along `axis` with `semi_angle`.
    Cone {
        origin: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        radius: f64,
        semi_angle: f64,
        direct: bool,
    },
    /// The sphere of `radius` about `center` whose pole is along `axis`.
    Sphere {
        center: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        radius: f64,
        direct: bool,
    },
    /// The torus about `center` with the given radii.
    Torus {
        center: Vector3,
        axis: Vector3,
        x_dir: Vector3,
        major_radius: f64,
        minor_radius: f64,
        direct: bool,
    },
}

/// A 2-D B-spline curve, as a face reports one of its edges in `(u, v)` space.
///
/// This is `Geom2d_BSplineCurve`'s pole/knot description plus the parameter
/// range the pcurve shares with its edge. The knot vector is the **distinct**
/// knots (`Geom_BSplineCurve::Knots`) with their multiplicities, not the expanded
/// sequence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bspline2dData {
    pub degree: i32,
    pub periodic: bool,
    pub rational: bool,
    pub poles: Vec<(f64, f64)>,
    pub weights: Vec<f64>,
    pub knots: Vec<f64>,
    pub multiplicities: Vec<i32>,
    pub first_parameter: f64,
    pub last_parameter: f64,
}

/// The knot/bounds description an interpolating B-spline surface reports.
///
/// The knot vectors are the **expanded** sequences (`Geom_BSplineSurface::
/// KnotSequence`), the same shape upstream's `UKnotSequence`/`VKnotSequence`
/// return.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BsplineSurfaceData {
    pub u_knots: Vec<f64>,
    pub v_knots: Vec<f64>,
    /// The parameter bounds `(first, last)` of each direction.
    pub u_bounds: (f64, f64),
    pub v_bounds: (f64, f64),
}

// ---------------------------------------------------------------------------
// Shape
// ---------------------------------------------------------------------------

/// A kernel-owned shape payload that can be cloned without a lock.
///
/// Kept private: [`Shape`] is the public handle. It exists because `Shape` must be
/// `Send` but **not** `Sync` (a kernel handle such as OCCT's `TopoDS_Shape` is `Send`
/// but not `Sync`), and `Arc<T>` is only `Send` when `T: Sync`. So `Shape` shares its
/// payload by asking the kernel to copy its own handle, never by reference counting it.
trait ShapeData: Any + Send {
    /// A new boxed copy of the payload (a kernel-handle copy is cheap).
    fn clone_box(&self) -> Box<dyn ShapeData>;
    /// Borrow for downcasting.
    fn as_any(&self) -> &dyn Any;
}

impl<T: Any + Send + Clone> ShapeData for T {
    fn clone_box(&self) -> Box<dyn ShapeData> {
        Box::new(self.clone())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// An opaque handle to a kernel shape.
///
/// Cheap to clone: cloning copies the kernel's own (reference-counted) handle through
/// [`ShapeData::clone_box`]. Equality is *handle identity* (two handles are equal only
/// if one was cloned from the other, or both from the same source), never geometric
/// equality; compare geometry by resolving to `ElementRef`s instead.
///
/// `Shape` is `Send` but not `Sync`. Documents are shared behind `Arc<Mutex<…>>`, which
/// only needs their contents to be `Send`; exclusive access comes from the document's
/// lock, so the seam neither needs a per-handle lock nor forces the kernel's handle to
/// be `Sync`.
pub struct Shape {
    inner: Box<dyn ShapeData>,
    /// Shared only to give clones a common identity for [`is_same`](Shape::is_same).
    /// `()` is `Sync`, so this token does not make `Shape` `Sync`.
    identity: Arc<()>,
    kind: &'static str,
}

impl Shape {
    /// Wrap a backend-specific, cloneable value as a shape handle.
    pub fn new<T: Any + Send + Clone>(data: T) -> Self {
        Shape {
            inner: Box::new(data),
            identity: Arc::new(()),
            kind: std::any::type_name::<T>(),
        }
    }

    /// Borrow the backend-specific value, if this handle wraps a `T`.
    ///
    /// A kernel backend uses this to recover its own shape type (for OCCT, the
    /// `TopoDS_Shape` wrapper) from the erased handle.
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.inner.as_any().downcast_ref::<T>()
    }

    /// The Rust type name of the wrapped value, for diagnostics.
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// Whether two handles share one identity (one derives from the other, or both
    /// derive from a common source).
    pub fn is_same(&self, other: &Shape) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }
}

impl Clone for Shape {
    fn clone(&self) -> Self {
        Shape {
            inner: self.inner.clone_box(),
            identity: Arc::clone(&self.identity),
            kind: self.kind,
        }
    }
}

impl fmt::Debug for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Shape({})", self.kind)
    }
}

impl PartialEq for Shape {
    fn eq(&self, other: &Self) -> bool {
        self.is_same(other)
    }
}

impl Eq for Shape {}

// ---------------------------------------------------------------------------
// History and element references
// ---------------------------------------------------------------------------

/// A reference to one sub-element of a shape (a face, an edge, …), by a stable
/// name rather than a positional index.
///
/// This is [`ferrocad_lineage::ElementRef`] with [`Shape`] as its payload; the
/// vocabulary itself lives in `ferrocad_lineage`, which never names a geometry
/// type. All fields and methods are those of the generic type.
pub type ElementRef = ferrocad_lineage::ElementRef<Shape>;

/// What one operation did to its inputs, in the kernel's own terms.
///
/// This is the raw material for the element map: a mapper folds it into stable names.
/// The kernel reports exactly what it knows; the mapper can be no better than this.
///
/// This is [`ferrocad_lineage::History`] with [`Shape`] as its payload. Its
/// `provenance` field carries the [`ElementId`] of each input relation; the
/// relation lists themselves keep positional names.
pub type History = ferrocad_lineage::History<Shape>;

/// The stable-name registry carried with a shape: `name -> current sub-shape`.
///
/// It is a cache and a persistence format, not the identity itself; names should be
/// re-derivable from [`History`] where possible, which is what lets old documents be
/// migrated after a rebuild.
///
/// This is [`ferrocad_lineage::ElementMap`] with [`Shape`] as its payload.
pub type ElementMap = ferrocad_lineage::ElementMap<Shape>;

/// A shape's accumulated provenance: the forward [`ElementMap`], its reverse view,
/// and the version of the naming rules that produced them.
///
/// This is [`ferrocad_lineage::Lineage`] with [`Shape`] as its payload.
pub type Lineage = ferrocad_lineage::Lineage<Shape>;

// These lineage types are not generic over the payload, so they are re-exported
// as themselves rather than aliased: [`ReverseMap`] is a `String`-keyed relation,
// [`MapVersion`]/[`NamePolicy`] describe rules, not shapes, and
// [`ElementId`]/[`OperandId`]/[`Provenance`]/[`Relation`] are identity metadata.
pub use ferrocad_lineage::{
    ElementId, MapVersion, NamePolicy, OperandId, Provenance, Relation, ReverseMap,
};

// ---------------------------------------------------------------------------
// Topology and selection vocabulary
// ---------------------------------------------------------------------------

/// The kind of a topological element, in FreeCAD's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ElementKind {
    Solid,
    Shell,
    Face,
    Wire,
    Edge,
    Vertex,
}

impl ElementKind {
    /// The FreeCAD name prefix (`Face` in `Face6`).
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Solid => "Solid",
            Self::Shell => "Shell",
            Self::Face => "Face",
            Self::Wire => "Wire",
            Self::Edge => "Edge",
            Self::Vertex => "Vertex",
        }
    }

    /// The element kinds a pick can resolve to, coarsest first.
    pub const ALL: [Self; 6] = [
        Self::Solid,
        Self::Shell,
        Self::Face,
        Self::Wire,
        Self::Edge,
        Self::Vertex,
    ];
}

/// Which sub-shapes a tolerance query or fixer considers, matching upstream's
/// `ShapeAnalysis_ShapeTolerance`/`ShapeFix_ShapeTolerance` shape-type argument.
///
/// The spellings are FreeCAD's `Part.Shape` subclasses: [`All`](Self::All) is
/// upstream's default (`TopAbs_SHAPE`) and covers vertices, edges and faces;
/// [`Shell`](Self::Shell) is the combined form that also visits the shell's
/// faces, edges and vertices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToleranceKind {
    /// Every vertex, edge and face (`Part.Shape`).
    All,
    Vertex,
    Edge,
    Face,
    /// Edges **and** their vertices (`Part.Wire`), as upstream documents it.
    Wire,
    /// The shell plus its faces, edges and vertices.
    Shell,
    Solid,
}

/// How smoothly two elements meet, as far as tangent propagation is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuity {
    /// Positional only (a sharp corner).
    C0,
    /// Tangent direction continuous; magnitude may jump (the usual fillet target).
    G1,
    /// Tangent direction and magnitude continuous.
    C1,
    /// Curvature continuous.
    G2,
    /// Curvature and its derivative continuous.
    C2,
}

/// How finely a kernel should tessellate a shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TessellationOptions {
    /// Linear deflection in model units. `None` lets the backend derive it from the
    /// shape's bounding box, because a fixed number is wrong at some model scale.
    pub linear_deflection: Option<f64>,
    /// Angular deflection in radians (OCCT's default is `0.5`).
    pub angular_deflection: f64,
    /// Whether the linear deflection is relative to the edge length (OCCT's
    /// `isRelative`).
    pub relative: bool,
}

impl Default for TessellationOptions {
    fn default() -> Self {
        Self {
            linear_deflection: None,
            angular_deflection: 0.5,
            relative: false,
        }
    }
}

impl TessellationOptions {
    /// Options with an explicit absolute linear deflection.
    pub fn absolute(linear_deflection: f64) -> Self {
        Self {
            linear_deflection: Some(linear_deflection),
            ..Self::default()
        }
    }
}

/// Upstream's default angular deflection for a linear one.
///
/// FreeCAD's `defaultAngularDeflection` (`TopoShape.cpp`): at most 0.1 rad, and
/// `linear * 5 + 0.005` below that, so a coarse linear request still bounds the
/// angular error and a fine one does not explode the triangle count. OCCT's own
/// default is 0.5 rad, which is far coarser than upstream's meshes.
pub fn default_angular_deflection(linear_deflection: f64) -> f64 {
    (linear_deflection * 5.0 + 0.005).min(0.1)
}

/// A display mesh with per-primitive sub-element ids.
///
/// This is the neutral bridge between a kernel and a renderer. It carries no kernel
/// types: `parts` holds the **names** a selection is expressed in (`Face6`, `Edge3`),
/// and a backend resolves a name to a sub-shape on demand.
///
/// The index bases are deliberately different from the names: `parts` ids are
/// **0-based**, while the names they denote are the kernel's own, usually 1-based
/// (`Face6` is `parts[5]`). Convert once, where the mesh is built.
///
/// `positions` are duplicated per face. A geometric vertex shared by two faces cannot
/// carry two part ids, and per-face triangulation keeps picking exact.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tessellation {
    /// Model-space positions.
    pub positions: Vec<[f32; 3]>,
    /// Model-space per-vertex normals; empty ⇒ flat-shaded per triangle.
    pub normals: Vec<[f32; 3]>,
    /// Flat triangle indices, three per triangle.
    pub triangles: Vec<u32>,
    /// The part id of each triangle (`triangles.len() / 3` entries).
    pub triangle_parts: Vec<u32>,
    /// Flat line indices, two per segment; one run per topological edge.
    pub edges: Vec<u32>,
    /// The part id of each segment (`edges.len() / 2` entries).
    pub segment_parts: Vec<u32>,
    /// One position index per topological vertex.
    pub vertices: Vec<u32>,
    /// The part id of each vertex (`vertices.len()` entries).
    pub vertex_parts: Vec<u32>,
    /// Part id → element name (`Face6`, `Edge3`, …).
    pub parts: Vec<String>,
}

impl Tessellation {
    /// Whether there is nothing to draw.
    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// The same tessellation with a rigid `matrix` applied to its positions and normals.
    ///
    /// The topology, the parts and every index are unchanged, so this is the cheap way to
    /// follow a **rigid** move: re-meshing the shape is ~1.4 s on a 300 k-triangle body,
    /// while transforming the positions it already has is a few milliseconds. Only valid
    /// for a transform that preserves distances — a scale would invalidate the deflection
    /// the mesh was built for.
    pub fn transformed(&self, matrix: &Matrix4) -> Tessellation {
        let mut moved = self.clone();
        for position in &mut moved.positions {
            let point = matrix.transform(&Vector3::new(
                f64::from(position[0]),
                f64::from(position[1]),
                f64::from(position[2]),
            ));
            *position = [point.x as f32, point.y as f32, point.z as f32];
        }
        for normal in &mut moved.normals {
            // A direction, not a point: the translation column and the `w` divide are the
            // point semantics, and applying them turned a +Z normal into (0.98, 0, 0.20)
            // under a pure translation.
            let [x, y, z] = [
                f64::from(normal[0]),
                f64::from(normal[1]),
                f64::from(normal[2]),
            ];
            let m = &matrix.m;
            let rotated = [
                m[0] * x + m[1] * y + m[2] * z,
                m[4] * x + m[5] * y + m[6] * z,
                m[8] * x + m[9] * y + m[10] * z,
            ];
            let length =
                (rotated[0] * rotated[0] + rotated[1] * rotated[1] + rotated[2] * rotated[2])
                    .sqrt();
            let scale = if length > 0.0 { 1.0 / length } else { 0.0 };
            *normal = [
                (rotated[0] * scale) as f32,
                (rotated[1] * scale) as f32,
                (rotated[2] * scale) as f32,
            ];
        }
        moved
    }

    /// The number of triangles.
    pub fn triangle_count(&self) -> usize {
        self.triangles.len() / 3
    }

    /// The number of line segments.
    pub fn segment_count(&self) -> usize {
        self.edges.len() / 2
    }

    /// The part id of triangle `index`, if the mesh is well-formed.
    pub fn part_id_of_triangle(&self, index: usize) -> Option<u32> {
        self.triangle_parts.get(index).copied()
    }

    /// The part id of segment `index`, if the mesh is well-formed.
    pub fn part_id_of_segment(&self, index: usize) -> Option<u32> {
        self.segment_parts.get(index).copied()
    }

    /// The part id of vertex `index`, if the mesh is well-formed.
    pub fn part_id_of_vertex(&self, index: usize) -> Option<u32> {
        self.vertex_parts.get(index).copied()
    }

    /// The element name for part `id`.
    pub fn part_name(&self, id: u32) -> Option<&str> {
        self.parts.get(id as usize).map(String::as_str)
    }

    /// The part id carrying `name`, if present.
    pub fn part_id(&self, name: &str) -> Option<u32> {
        self.parts
            .iter()
            .position(|candidate| candidate == name)
            .map(|index| index as u32)
    }
}

/// A one-entry memo of the last tessellation of a shape handle.
///
/// Tessellating costs the kernel roughly per **face**, not per triangle — the mesher
/// walks every face whether or not it is already triangulated — and a display sync
/// asks every object for its mesh. Without a memo, an edit to one object re-meshes the
/// whole document.
///
/// An entry is reused only for the exact handle it was built from
/// ([`Shape::is_same`]) at the same deflections. Every kernel operation returns a new
/// handle and none mutates one in place, so handle identity is the invalidation
/// signal; holding the handle in the entry keeps its identity alive.
#[derive(Default)]
pub struct TessellationCache {
    entry: Mutex<Option<CachedTessellation>>,
}

struct CachedTessellation {
    shape: Shape,
    linear: f64,
    angular: f64,
    /// The rigid move accumulated since `tessellation` was built, applied to it to reach
    /// world coordinates.
    ///
    /// Kept instead of rewriting the vertices: a placement write used to re-bake the shape
    /// and transform every position ([`record_rigid`](TessellationCache::record_rigid)),
    /// which made a move look like an edit to everything downstream — the stage re-emitted
    /// 1.24 M vertices and the GPU re-uploaded them for geometry that had not changed.
    /// Now the mesh stays in the frame it was built in and the transform travels beside
    /// it, so a display sync that can carry a matrix
    /// ([`placed`](ShapeProperty)) takes it instead of a copy.
    delta: Placement,
    tessellation: Arc<Tessellation>,
    /// `tessellation` with [`delta`](Self::delta) applied, built on first request and
    /// dropped whenever the delta changes.
    placed: Option<Arc<Tessellation>>,
}

impl TessellationCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// The tessellation of `shape` at these deflections.
    ///
    /// `build` runs only on a miss, and while the cache is locked: a cache belongs to
    /// one shape, so a build that hits it is a caller bug rather than a contention
    /// case. The value is shared, so a caller that must transform it (baking an object
    /// placement into the positions) clones the [`Tessellation`].
    pub fn get_or_build<F>(
        &self,
        shape: &Shape,
        linear: f64,
        angular: f64,
        build: F,
    ) -> Result<Arc<Tessellation>, GeomError>
    where
        F: FnOnce() -> Result<Tessellation, GeomError>,
    {
        let mut entry = self.entry.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(cached) = entry.as_ref() {
            if cached.linear == linear && cached.angular == angular && cached.shape.is_same(shape) {
                return Ok(Arc::clone(&cached.tessellation));
            }
        }
        let tessellation = Arc::new(build()?);
        *entry = Some(CachedTessellation {
            shape: shape.clone(),
            linear,
            angular,
            delta: Placement::identity(),
            tessellation: Arc::clone(&tessellation),
            placed: None,
        });
        Ok(tessellation)
    }

    /// Re-key the cached tessellation onto `to`, which is the cached frame moved rigidly
    /// by `delta`.
    ///
    /// This is what a placement write needs. The memo is keyed on the shape **handle**, and
    /// a re-bake replaces it, so without this every `obj.Placement = …` threw the memo away
    /// and the next display sync re-meshed the body — 1.4 s on the 900a document, for a
    /// transform the renderer could have applied itself.
    ///
    /// The vertices are **not** rewritten: the move is kept as an accumulated
    /// [`delta`](Self::delta) beside the mesh, so this is a matrix multiply rather than a
    /// copy of every position. A caller that wants world coordinates asks for
    /// [`placed`](Self::placed); one that can carry a transform (a display sync) asks for
    /// [`get_or_build`](Self::get_or_build) and [`delta`](Self::delta) instead. Returns
    /// whether there was an entry to carry over (a shape that was never tessellated needs
    /// nothing).
    pub fn record_rigid(&self, from: &Shape, to: &Shape, delta: &Placement) -> bool {
        let mut entry = self.entry.lock().unwrap_or_else(|error| error.into_inner());
        let Some(cached) = entry.as_ref() else {
            return false;
        };
        if !cached.shape.is_same(from) {
            return false;
        }
        *entry = Some(CachedTessellation {
            shape: to.clone(),
            linear: cached.linear,
            angular: cached.angular,
            delta: delta.compose(&cached.delta),
            tessellation: Arc::clone(&cached.tessellation),
            placed: None,
        });
        true
    }

    /// The rigid move accumulated since the cached mesh was built.
    pub fn delta(&self) -> Placement {
        let entry = self.entry.lock().unwrap_or_else(|error| error.into_inner());
        entry
            .as_ref()
            .map(|cached| cached.delta)
            .unwrap_or_else(Placement::identity)
    }

    /// The cached mesh in world coordinates, with [`delta`](Self::delta) applied.
    ///
    /// Built once per delta and kept, so a caller that needs world positions repeatedly
    /// (the `Shape.mesh` view a Python hook draws with) pays the transform once; the frame
    /// the mesh was built in stays untouched for a caller that can carry a matrix.
    pub fn placed(&self) -> Arc<Tessellation> {
        let mut entry = self.entry.lock().unwrap_or_else(|error| error.into_inner());
        let Some(cached) = entry.as_mut() else {
            return Arc::new(Tessellation::default());
        };
        if cached.delta == Placement::identity() {
            return Arc::clone(&cached.tessellation);
        }
        if let Some(placed) = &cached.placed {
            return Arc::clone(placed);
        }
        let placed = Arc::new(cached.tessellation.transformed(&cached.delta.to_matrix()));
        cached.placed = Some(Arc::clone(&placed));
        placed
    }
}

/// The operations a backend supports.
///
/// Presentation code consults this before offering a manipulator: a mesh-only backend
/// can return [`Capabilities::empty`], and the fillet or draft tools simply never
/// materialise, rather than every backend stubbing `fillet` with an error.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities(u32);

impl Capabilities {
    /// Boolean union/difference.
    pub const BOOLEANS: Self = Self(1 << 0);
    /// Edge filleting.
    pub const FILLET: Self = Self(1 << 1);
    /// Edge chamfering, including the asymmetric form.
    pub const CHAMFER: Self = Self(1 << 2);
    /// Display tessellation.
    pub const TESSELLATION: Self = Self(1 << 3);
    /// Sub-element enumeration and adjacency.
    pub const TOPOLOGY: Self = Self(1 << 4);

    /// No operations (a null or display-only backend).
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Every operation defined above.
    pub const fn all() -> Self {
        Self::BOOLEANS
            .union(Self::FILLET)
            .union(Self::CHAMFER)
            .union(Self::TESSELLATION)
            .union(Self::TOPOLOGY)
    }

    /// Combine two capability sets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether **every** capability in `other` is present.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether the set is empty.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Capabilities {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

/// One object plus the sub-elements selected on it.
///
/// `object` is the picking identity the viewport reports (a stage item's entity id);
/// the host maps it to a document object. `elements` are kernel names (`Face6`); an
/// empty list means the whole shape.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionRef {
    pub object: u32,
    pub elements: Vec<String>,
}

impl SelectionRef {
    /// The whole object, with no sub-element.
    pub fn whole(object: u32) -> Self {
        Self {
            object,
            elements: Vec::new(),
        }
    }

    /// One named sub-element of `object`.
    pub fn element(object: u32, name: impl Into<String>) -> Self {
        Self {
            object,
            elements: vec![name.into()],
        }
    }

    /// Whether the whole object is selected.
    pub fn is_whole(&self) -> bool {
        self.elements.is_empty()
    }
}

// ---------------------------------------------------------------------------
// The backend trait
// ---------------------------------------------------------------------------

/// The output of a shape operation: the resulting shape and what changed.
#[derive(Debug, Clone, PartialEq)]
pub struct OpResult {
    pub shape: Shape,
    pub history: History,
}

impl OpResult {
    pub fn new(shape: Shape, history: History) -> Self {
        OpResult { shape, history }
    }
}

/// Ask a boolean for the kernel's **automatic** fuzzy value.
///
/// Upstream's `TopoShape::makeElementBoolean` takes the fuzzy value as a signed
/// tolerance: `0` leaves the kernel's confusion tolerance, a positive value is used as
/// given, and a negative one means "compute it" (the operands' bounding-box diagonal
/// times `Precision::Confusion`, `FCBRepAlgoAPIHelper::setAutoFuzzy`). This constant
/// names the negative case so a call site reads as the intent rather than as `-1.0`.
pub const AUTO_FUZZY: f64 = -1.0;

/// A boxed kernel error.
///
/// A backend is a shared service injected at runtime (`Arc<dyn GeometryBackend>`),
/// and a trait object cannot carry an associated `Error` type. Each backend therefore
/// keeps its own concrete error enum (for its own tests and diagnostics) and boxes it
/// here — via `?` or `.into()` at the seam. Callers still read a real `Display` message.
pub type GeomError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// An operation this backend does not implement.
#[derive(Debug)]
pub struct UnsupportedOperation(pub &'static str);

impl fmt::Display for UnsupportedOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the geometry backend does not support {}.", self.0)
    }
}

impl std::error::Error for UnsupportedOperation {}

/// The error a backend returns for an operation it does not implement.
pub fn unsupported(operation: &'static str) -> GeomError {
    Box::new(UnsupportedOperation(operation))
}

/// Why a backend rejected an input as invalid.
///
/// This is deliberately kernel-neutral plain data. [`GeometryBackend`] is
/// object-safe and a workbench composes with it without naming a specific kernel,
/// so a reason cannot be recovered by downcasting above the seam. Every variant
/// means the *user* asked for something invalid and can recover by changing the
/// input; a kernel that cannot say that must report [`FailureKind::Kernel`]
/// instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidReason {
    /// A numeric input was zero, negative, non-finite, or outside its valid range
    /// (a fillet radius, an offset distance, a tolerance, a deflection, …).
    NonPositiveValue,
    /// The operation was given nothing to act on (no edges, no sections, no
    /// tools, …).
    EmptySelection,
    /// A shape handle was empty or otherwise unusable.
    NullShape,
    /// An element reference is not part of the shape it was applied to.
    EdgeNotOnShape,
    /// An element reference did not resolve to the kind of sub-shape the
    /// operation needs.
    UnresolvableElement,
    /// The profile has no extent around the axis it is revolved about, so the
    /// sweep would be empty (a curve lying on its own revolution axis).
    DegenerateProfile,
    /// An input this backend rejected that has no more specific variant yet. The
    /// original diagnostic text is kept so it is not lost.
    Other(String),
}

impl fmt::Display for InvalidReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidReason::NonPositiveValue => write!(f, "a size is out of range"),
            InvalidReason::EmptySelection => write!(f, "nothing was selected"),
            InvalidReason::NullShape => write!(f, "a shape is empty"),
            InvalidReason::EdgeNotOnShape => write!(f, "the edge is not part of the shape"),
            InvalidReason::UnresolvableElement => write!(f, "an element could not be resolved"),
            InvalidReason::DegenerateProfile => write!(f, "the profile lies on the revolve axis"),
            InvalidReason::Other(what) => write!(f, "{what}"),
        }
    }
}

/// The failure classes a caller must be able to tell apart.
///
/// The split is a product rule, not a rendering detail: a domain error presented
/// as a bug teaches users to distrust the tool, and a kernel bug presented as
/// user error hides real regressions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureKind {
    /// The user asked for something invalid. Recoverable by steering the input;
    /// the UI must not offer to report it as a bug.
    Invalid {
        reason: InvalidReason,
        message: String,
    },
    /// A kernel anomaly — a bug in FerroCAD or in the geometry kernel. Reportable;
    /// the UI must never present it as the user's fault.
    Kernel {
        operation: &'static str,
        message: String,
    },
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FailureKind::Invalid { reason, message } => {
                write!(f, "{message} (reason: {reason})")
            }
            FailureKind::Kernel { operation, message } if operation.is_empty() => {
                write!(f, "{message}")
            }
            FailureKind::Kernel { operation, message } => write!(f, "{operation}: {message}"),
        }
    }
}

/// A failure a document holds and the UI can act on.
///
/// [`FailureKind`] is the classification a backend produces at the seam; this is
/// the document's record of it, paired with the recovery the UI may offer. It
/// lives beside [`FailureKind`] so the conversion is one function; `ferrocad_core`
/// depends on this crate to store it on `DocumentObject`.
#[derive(Debug, Clone, PartialEq)]
pub enum OperationFailure {
    /// The user asked for something invalid. Recoverable by steering the input;
    /// the UI must not offer to report it as a bug.
    InvalidGeometry {
        reason: InvalidReason,
        recover: Recovery,
    },
    /// A kernel anomaly — a bug in FerroCAD or in the geometry kernel. Reportable.
    Kernel(StandardFailureRecord),
}

impl OperationFailure {
    /// Build the document record from a backend's [`FailureKind`].
    ///
    /// `kernel` names the backend that classified the error and is used only for
    /// a kernel record. A domain error starts with [`Recovery::RollBackOnly`];
    /// the specific recoveries are added by the feature that knows them.
    pub fn from_kind(kind: FailureKind, kernel: &'static str) -> Self {
        match kind {
            FailureKind::Invalid { reason, .. } => OperationFailure::InvalidGeometry {
                reason,
                recover: Recovery::RollBackOnly,
            },
            FailureKind::Kernel { operation, message } => {
                OperationFailure::Kernel(StandardFailureRecord {
                    operation,
                    message,
                    kernel,
                })
            }
        }
    }
}

impl fmt::Display for OperationFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OperationFailure::InvalidGeometry { reason, .. } => write!(f, "{reason}"),
            OperationFailure::Kernel(record) => write!(f, "{}: {}", record.operation, record.message),
        }
    }
}

/// How the UI can help the user recover from an invalid-geometry failure.
#[derive(Debug, Clone, PartialEq)]
pub enum Recovery {
    /// Select the feature that already owns the offending edge and open its
    /// radius field. `fillet` is the feature's **document name**, which survives
    /// serialization and needs no object-id plumbing above the seam.
    AdjustExistingFillet { fillet: String },
    /// Clamp the offending field to the largest value that works.
    ReduceRadius { max: f64 },
    /// No safe automatic repair: keep the last good shape and explain.
    RollBackOnly,
}

/// A plain-data snapshot of a kernel failure, constructible by any backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandardFailureRecord {
    /// The operation that failed (`"fillet"`, `"cut"`, …).
    pub operation: &'static str,
    /// The kernel's own message.
    pub message: String,
    /// The backend that reported it (`"OCCT"`, …).
    pub kernel: &'static str,
}

/// A geometry kernel.
///
/// One method per operation the workbenches actually call; the set grows with them.
/// Implementations are stateless with respect to the call (`&self`); each operation
/// builds whatever it needs and returns an owned [`OpResult`].
///
/// The trait is `Send + Sync` and object-safe, because a backend is a shared service:
/// an application installs one and hands it out as an `Arc<dyn GeometryBackend>`, so a
/// workbench (Part) can be composed with a kernel without depending on it.
/// The integral properties of a shape, in the kernel's length units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MassProperties {
    pub length: f64,
    pub area: f64,
    pub volume: f64,
    pub center_of_mass: Vector3,
}

/// The principal axes of a shape (`Shape.PrincipalProperties`).
///
/// The kernel diagonalises the inertia matrix; `moments` are the eigenvalues in
/// the kernel's order, `axes` the matching unit eigenvectors, and
/// `radius_of_gyration` the moments divided by the total mass/area/length. The
/// two flags say whether the shape has a symmetry axis (two equal moments) or a
/// symmetry point (all three equal).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrincipalProperties {
    pub symmetry_axis: bool,
    pub symmetry_point: bool,
    pub moments: (f64, f64, f64),
    pub axes: (Vector3, Vector3, Vector3),
    pub radius_of_gyration: (f64, f64, f64),
}

/// The result of a closest-point query between two shapes
/// (`BRepExtrema_DistShapeShape`, upstream `Shape.distToShape`).
///
/// `first` is the closest point on the first shape and `second` the closest
/// point on the second, so the pair spans exactly `distance`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeDistance {
    pub distance: f64,
    pub first: Vector3,
    pub second: Vector3,
}

/// One mutating edit on a `Geom_BSplineCurve`.
///
/// The fields mirror the OCCT overloads one for one, so a backend can forward an
/// edit without knowing which Python method called it: `index`/`from_index` are
/// 1-based unique-knot indices, `multiplicity` is the *absolute* multiplicity of
/// the OCCT two/three-argument forms, and `increment` is the relative change of
/// `IncrementMultiplicity`. `SetKnot` with `multiplicity: None` keeps the current
/// multiplicity (OCCT's `M = -1` default).
#[derive(Clone, Debug, PartialEq)]
pub enum BsplineEdit {
    /// `Geom_BSplineCurve::IncreaseDegree`.
    IncreaseDegree { degree: i32 },
    /// The two-argument `Geom_BSplineCurve::IncreaseMultiplicity`.
    IncreaseMultiplicity { index: i32, multiplicity: i32 },
    /// The three-argument `Geom_BSplineCurve::IncreaseMultiplicity`.
    IncreaseMultiplicityRange {
        from_index: i32,
        to_index: i32,
        multiplicity: i32,
    },
    /// `Geom_BSplineCurve::IncrementMultiplicity`.
    IncrementMultiplicity {
        from_index: i32,
        to_index: i32,
        increment: i32,
    },
    /// `Geom_BSplineCurve::InsertKnots`.
    InsertKnots {
        knots: Vec<f64>,
        multiplicities: Vec<i32>,
        tolerance: f64,
        add: bool,
    },
    /// `Geom_BSplineCurve::SetKnot`; `None` keeps the current multiplicity.
    SetKnot {
        index: i32,
        value: f64,
        multiplicity: Option<i32>,
    },
    /// `Geom_BSplineCurve::Segment`: restrict the curve to `[u1, u2]`.
    Segment { u1: f64, u2: f64 },
    /// `Geom_BSplineCurve::RemoveKnot`; `index` is 1-based. A refusal answers the
    /// unchanged curve so the caller can report upstream's `False`.
    RemoveKnot {
        index: i32,
        multiplicity: i32,
        tolerance: f64,
    },
    /// `Geom_BSplineCurve::SetPeriodic` when `periodic`, `SetNotPeriodic` otherwise.
    SetPeriodicity { periodic: bool },
}

pub trait GeometryBackend: Send + Sync {
    /// A rectangular box with its corner at the origin.
    fn make_box(&self, length: f64, width: f64, height: f64) -> Result<Shape, GeomError>;

    /// A cylinder of `radius` and `height`, growing from `base` along `direction`.
    fn make_cylinder(
        &self,
        _radius: f64,
        _height: f64,
        _base: Vector3,
        _direction: Vector3,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_cylinder"))
    }

    /// A sphere of `radius` centred at `center`.
    fn make_sphere(&self, _radius: f64, _center: Vector3) -> Result<Shape, GeomError> {
        Err(unsupported("make_sphere"))
    }

    /// A (truncated) cone: `radius1` at `base`, `radius2` at `base + height * direction`.
    fn make_cone(
        &self,
        _radius1: f64,
        _radius2: f64,
        _height: f64,
        _base: Vector3,
        _direction: Vector3,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_cone"))
    }

    /// Build an edge from an analytic curve (the analytic half's kernel entry).
    ///
    /// This is the one method that crosses from [`ferrocad_curves`] into the
    /// kernel; the curve types themselves never name a [`Shape`]. An infinite
    /// [`Line`](ferrocad_curves::Line) has no bounded edge, and a backend may not
    /// implement every curve kind (OCCT 7.8's bindings here build lines, segments,
    /// circles and arcs, not ellipses).
    fn make_edge(&self, _curve: &EdgeCurve) -> Result<Shape, GeomError> {
        Err(unsupported("make_edge"))
    }

    /// Join edges into one wire (`Part.Wire`).
    ///
    /// The edges must be bounded and connect in order; a backend that cannot join
    /// them reports the failure. The default reports the operation as unsupported.
    fn make_wire(&self, _edges: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_wire"))
    }

    /// A vertex at `point` (`Part.Vertex`).
    fn make_vertex(&self, _point: Vector3) -> Result<Shape, GeomError> {
        Err(unsupported("make_vertex"))
    }

    /// The point of a vertex shape (`Vertex.Point`), when it is one.
    fn vertex_point(&self, _shape: &Shape) -> Option<Vector3> {
        None
    }

    /// An interpolating B-spline edge through `points` (`Part.BSplineCurve`).
    fn make_bspline_edge(&self, _points: &[Vector3], _periodic: bool) -> Result<Shape, GeomError> {
        Err(unsupported("make_bspline_edge"))
    }

    /// A B-spline edge whose control points are `poles` (`Part.BSplineCurve(poles, …)`).
    fn make_bspline_poles(
        &self,
        _poles: &[Vector3],
        _degree: i32,
        _periodic: bool,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_bspline_poles"))
    }

    /// A face from one or more wires (`Part.makeFace`): the first is the outer
    /// boundary, the rest are holes. A backend that cannot build planar faces
    /// reports the operation as unsupported.
    fn make_face(&self, _wires: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_face"))
    }

    /// One face per boundary wire (`Part::FaceMakerUnified` with independent
    /// wires). Wires that bound the same face belong to [`make_face`]; this is the
    /// multi-region form, which returns a compound when there is more than one.
    fn make_faces(&self, _wires: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_faces"))
    }

    /// Attach a further boundary wire to an existing face (`Face.addWire`).
    ///
    /// Upstream is `BRep_Builder::Add(face, wire)`: the wire is attached exactly
    /// as given, with no orientation or containment test, so a caller that means
    /// a hole reverses its wire first (`SimpleCAD`'s concentric offset).
    fn add_wire_to_face(&self, _face: &Shape, _wire: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("add_wire_to_face"))
    }

    /// A face on an elementary `surface`, bounded by `wires`
    /// (`Part.Face(surface, wires)`).
    ///
    /// The first wire is the boundary and the rest are added as further bounds;
    /// upstream's `BRepBuilderAPI_MakeFace(Geom_Surface, wire)` does not reorder
    /// them, so an inner wire only subtracts if it is already reverse-oriented.
    ///
    /// The default reports the operation as unsupported.
    fn make_face_on_surface(
        &self,
        _surface: &SurfaceSpec,
        _wires: &[Shape],
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_face_on_surface"))
    }

    /// The face of an elementary `surface` over the parameter rectangle
    /// `(u1, u2, v1, v2)` (`GeomSurface.toShape`, upstream's
    /// `BRepBuilderAPI_MakeFace(Geom_Surface, u1, u2, v1, v2)`).
    ///
    /// The default reports the operation as unsupported.
    fn make_face_on_band(
        &self,
        _surface: &SurfaceSpec,
        _u1: f64,
        _u2: f64,
        _v1: f64,
        _v2: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_face_on_band"))
    }

    /// `shape` moved by a **rigid** `placement`, keeping its native identity
    /// (`Shape.Placement`, which upstream stores as a `TopLoc_Location`).
    ///
    /// Re-baking the coordinates would give the same geometry, but every sub-shape
    /// handle would be new: `isPartner` would stop recognising the moved shape as
    /// the one it came from, and a style map (or a native cache) keyed on identity
    /// would lose it. The default re-bakes by transforming, which is correct
    /// geometry and the right fallback for a backend with no location concept.
    fn relocate(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        self.transform(shape, &placement.to_matrix())
    }

    /// The backing surface's FreeCAD type id (`Face.Surface.TypeId`).
    fn surface_type(&self, _shape: &Shape) -> Option<String> {
        None
    }

    /// The backing surface's elementary frame (`Face.Surface` for a plane,
    /// cylinder, cone, sphere or torus), in the **actual** parameterisation the
    /// backend's `face_value_at` uses.
    ///
    /// The default reports no data; a backend that can classify a face's
    /// surface overrides this. Other surface kinds (a B-spline, a surface of
    /// revolution, …) are reported as [`SurfaceData::Other`] so the type id is
    /// still available.
    fn surface_data(&self, _shape: &Shape) -> Option<SurfaceData> {
        None
    }

    /// Sew the faces of `shape` into shells (`Shape.sewShape`,
    /// `BRepBuilderAPI_Sewing`), joining boundaries within `tolerance`.
    ///
    /// The default reports the operation as unsupported.
    fn sew(&self, _shape: &Shape, _tolerance: f64) -> Result<Shape, GeomError> {
        Err(unsupported("sew"))
    }

    /// Connect the shape's edges into wires (`Shape.connectEdgesToWires`,
    /// `ShapeAnalysis_FreeBounds::ConnectEdgesToWires`).
    ///
    /// Returns a compound of the connected wires. `shared` lets adjacent wires
    /// share vertices within `tolerance`, which is upstream's flag. The default
    /// reports the operation as unsupported.
    fn connect_edges_to_wires(
        &self,
        _shape: &Shape,
        _shared: bool,
        _tolerance: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("connect_edges_to_wires"))
    }

    /// Convert every curve and surface to its NURBS form (`Shape.toNurbs`,
    /// `BRepBuilderAPI_NurbsConvert`).
    ///
    /// The default reports the operation as unsupported.
    fn to_nurbs(&self, _shape: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("to_nurbs"))
    }

    /// A copy of `shape` with a new orientation (`Shape.Orientation = …`).
    ///
    /// The accepted names are FreeCAD's: `"Forward"`, `"Reversed"`, `"Internal"`
    /// and `"External"`. The default reports the operation as unsupported.
    fn with_orientation(&self, _shape: &Shape, _orientation: &str) -> Result<Shape, GeomError> {
        Err(unsupported("with_orientation"))
    }

    /// The sub-shapes of an arbitrary OCCT shape type (`"Compound"`,
    /// `"CompSolid"`), in kernel order, as the `TopExp::MapShapes` walk visits
    /// them.
    ///
    /// [`ElementKind`] deliberately covers only the six picked kinds; this is the
    /// escape hatch for the two aggregate types (`Shape.Compounds` /
    /// `Shape.CompSolids`), which are enumerated but never picked. The default
    /// reports none.
    fn sub_shapes_of_type(&self, _shape: &Shape, _kind: &str) -> Vec<Shape> {
        Vec::new()
    }

    /// The sub-shapes of `kind` (`TopExp::MapShapes` order, de-duplicated), minus
    /// those that have an ancestor of type `avoid` (`Shape.getChildShapes(type,
    /// avoid)`).
    ///
    /// `kind` and `avoid` are upstream's `TopoShape::shapeType` spellings (`Face`,
    /// `Solid`, …); a spelling the backend does not know is an error, because
    /// upstream raises. An empty/absent `avoid` keeps everything.
    fn child_shapes_of_type(
        &self,
        _shape: &Shape,
        _kind: &str,
        _avoid: Option<&str>,
    ) -> Result<Vec<Shape>, GeomError> {
        Err(unsupported("child_shapes_of_type"))
    }

    /// A handle whose kernel shape is null (`Shape.nullify`). The default reports
    /// the operation as unsupported.
    fn null_shape(&self) -> Option<Shape> {
        None
    }

    /// The topological kind the kernel reports for `shape` — one of `"Compound"`,
    /// `"CompSolid"`, `"Solid"`, `"Shell"`, `"Face"`, `"Wire"`, `"Edge"`,
    /// `"Vertex"`.
    ///
    /// This is the kernel's own answer (`TopoDS_Shape::ShapeType`), not a walk over
    /// the sub-shape lists: a compound that holds exactly one solid is still a
    /// compound. Upstream's `MultiFuse`/`MultiCommon` use it to decide whether a
    /// single linked argument is a container to flatten. The default reports `None`.
    fn shape_type(&self, _shape: &Shape) -> Option<&'static str> {
        None
    }

    /// The outer boundary wire of a face (`Face.OuterWire`).
    fn outer_wire(&self, _shape: &Shape) -> Option<Shape> {
        None
    }

    /// The analytic curve behind an edge (`edge.Curve` upstream).
    ///
    /// A bounded edge reports its **basis** curve: an edge built from a segment
    /// comes back as a [`Line`](ferrocad_curves::Line), as upstream
    /// `Part.LineSegment(...).toShape().Curve` does. The default reports the
    /// operation as unsupported.
    fn curve_of(&self, _shape: &Shape) -> Result<EdgeCurve, GeomError> {
        Err(unsupported("curve_of"))
    }

    /// Boolean union.
    ///
    /// `tolerance` is upstream `TopoShape::makeElementBoolean`'s `tol`, and it decides
    /// the kernel's fuzzy value:
    ///
    /// - **`0`** leaves the kernel's own confusion tolerance alone;
    /// - **positive** is used as the fuzzy value (`SetFuzzyValue`);
    /// - **negative** ([`AUTO_FUZZY`]) is upstream's automatic value, the operands'
    ///   bounding-box diagonal times `Precision::Confusion()`.
    ///
    /// A backend that has no fuzzy control ignores it.
    fn fuse(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError>;

    /// Boolean difference, `a` minus `b`. `tolerance` as [`fuse`](Self::fuse).
    fn cut(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError>;

    /// Boolean intersection. `tolerance` as [`fuse`](Self::fuse).
    fn common(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
        Err(unsupported("common"))
    }

    /// A compound of `shapes` (`Part::Compound`).
    fn make_compound(&self, _shapes: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_compound"))
    }

    /// A comp-solid of `solids` (`Part.CompSolid`).
    fn make_comp_solid(&self, _solids: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_comp_solid"))
    }

    /// A solid from one closed shell (`Part.makeSolid`).
    fn make_solid(&self, _shell: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("make_solid"))
    }

    /// A shell from a list of faces (`Part.makeShell`).
    ///
    /// The faces are grouped into a shell without sewing, so a backend that does
    /// not support shells reports the operation as unsupported.
    fn make_shell(&self, _faces: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_shell"))
    }

    /// A shell from boundary wires, one planar face per wire
    /// (`Part.makeShellFromWires`).
    fn make_shell_from_wires(&self, _wires: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_shell_from_wires"))
    }

    /// A loft through the section wires (`Part.makeLoft`).
    ///
    /// `solid` closes the first and last section into a solid; the default false
    /// produces the open shell upstream's `Part.makeLoft` returns.
    fn make_loft(&self, _wires: &[Shape], _solid: bool) -> Result<Shape, GeomError> {
        Err(unsupported("make_loft"))
    }

    /// A ruled surface spanning two edges (`Part.makeRuledSurface`).
    fn make_ruled_surface(&self, _first: &Shape, _second: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("make_ruled_surface"))
    }

    /// Sweep `profile` along `spine` (`Part.makeSweepSurface`).
    ///
    /// The profile is carried along the spine with the spine's own frame; the
    /// result is the lateral surface, not a capped solid. `tolerance` is
    /// upstream's approximation tolerance. A backend without pipe sweeping
    /// reports the operation as unsupported.
    fn make_pipe(
        &self,
        _spine: &Shape,
        _profile: &Shape,
        _tolerance: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_pipe"))
    }

    /// A face filled through the boundary edges (`Part.makeFilledFace`).
    fn make_filled_face(&self, _edges: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("make_filled_face"))
    }

    /// The element map a shape carries on its own, with no operation history.
    ///
    /// A result a factory builds directly (a shell, a solid, a loft, a filled
    /// face) is named by that factory, the way upstream's `makeElementShell`,
    /// `makeElementSolid`, `makeElementLoft` and `makeElementFilledFace` name
    /// every result element positionally. The default has no names; a backend
    /// that keeps positional identities overrides this.
    ///
    /// This is deliberately *not* attached to every shape: a primitive and a
    /// single-body operation result carry the names of the operation that made
    /// them, and naming all of their elements here would activate upstream's
    /// guarded sizes for shapes whose naming policy differs.
    fn intrinsic_lineage(&self, _shape: &Shape) -> Result<Lineage, GeomError> {
        Ok(Lineage::default())
    }

    /// Sweep `shape` along `vector` (`Shape.extrude`).
    fn extrude(&self, _shape: &Shape, _vector: Vector3) -> Result<Shape, GeomError> {
        Err(unsupported("extrude"))
    }

    /// The direction of a straight edge (`Part::Extrusion`'s `DirMode = Edge`).
    ///
    /// `None` when the edge is not a line, or the backend cannot ask.
    fn line_direction(&self, _edge: &Shape) -> Option<Vector3> {
        None
    }

    /// The normal of the plane `shape` lies in (`Part::Extrusion`'s `DirMode = Normal`).
    ///
    /// `None` when the shape is not planar, or the backend cannot ask.
    fn planar_normal(&self, _shape: &Shape) -> Option<Vector3> {
        None
    }

    /// Revolve `shape` about the axis through `center` along `axis` by `angle`
    /// **radians** (`Shape.revolve`).
    fn revolve(
        &self,
        _shape: &Shape,
        _center: Vector3,
        _axis: Vector3,
        _angle: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("revolve"))
    }

    /// The axis-aligned bounds `(min, max)` of `shape` (`Shape.BoundBox`).
    ///
    /// A backend that cannot bound the shape (or a null shape) reports `None`.
    fn bounds(&self, _shape: &Shape) -> Option<(Vector3, Vector3)> {
        None
    }

    /// Whether any extent of `shape`'s bounds reaches the kernel's "infinite"
    /// value (`Shape.isInfinite`).
    ///
    /// Upstream measures the shape's axis-aligned bounds and asks
    /// `Precision::IsInfinite` of each span, so an unbounded plane, cylinder or
    /// extrusion is infinite. A backend that cannot bound the shape reports
    /// `false`, as does a null shape.
    fn is_infinite(&self, _shape: &Shape) -> bool {
        false
    }

    /// Length, area, volume and centre of mass (`Shape.Length`/`Area`/`Volume`/
    /// `CenterOfMass`). A backend that cannot measure the shape reports `None`.
    fn mass_properties(&self, _shape: &Shape) -> Option<MassProperties> {
        None
    }

    /// The centre of mass in the property regime that matches the shape type
    /// (`Shape.CenterOfMass`): volume for a solid, surface for a face or shell,
    /// linear for an edge or wire, and the point for a vertex.
    ///
    /// The default uses [`mass_properties`](Self::mass_properties), which is the
    /// volume regime.
    fn center_of_mass(&self, shape: &Shape) -> Option<Vector3> {
        self.mass_properties(shape)
            .map(|mass| mass.center_of_mass)
    }

    /// The first moments of volume `(lx, ly, lz)` (`Shape.StaticMoments`),
    /// straight from the kernel's integral so the values match its precision.
    fn static_moments(&self, _shape: &Shape) -> Option<[f64; 3]> {
        None
    }

    /// Whether every sub-shape of `shape` passes the kernel's validity checks
    /// (`Shape.isValid`).
    ///
    /// A backend that cannot check validity reports `false`; so does a null
    /// shape.
    fn is_valid(&self, _shape: &Shape) -> bool {
        false
    }

    /// The 3x3 rotational inertia matrix of `shape`, embedded in the top-left of
    /// a 4x4 whose last row and column are the identity's (`Shape.MatrixOfInertia`).
    ///
    /// The kernel integrates over the shape's highest dimension, as upstream does:
    /// volume for a solid, area for a face, length for an edge. A backend that
    /// cannot measure the shape reports `None`.
    fn inertia_matrix(&self, _shape: &Shape) -> Option<Matrix4> {
        None
    }

    /// The principal moments, axes and radii of gyration
    /// (`Shape.PrincipalProperties`). `None` when the kernel cannot measure it.
    fn principal_properties(&self, _shape: &Shape) -> Option<PrincipalProperties> {
        None
    }

    /// A copy of `shape` with redundant edges/faces unified (`Shape.cleaned`).
    ///
    /// A backend without a cleaning pass reports `None`; the caller keeps the
    /// original shape.
    fn clean(&self, _shape: &Shape) -> Option<Shape> {
        None
    }

    /// `shape` with redundant edges unified, **and** the relations that name it
    /// (upstream's `Refine` flag / `TopoShape::makeElementRefine`).
    ///
    /// This is [`clean`](Self::clean) with a lineage: an element the unifier kept is
    /// reported as an identity relation under its new position, so a name recorded
    /// before the refine still resolves after it. A merged element has no relation the
    /// kernel exposes through most bindings (the unifier reports no `Modified` map), so
    /// its input names are retired rather than invented — a backend that can prove the
    /// merge may report it as modified instead.
    ///
    /// A backend with no cleaning pass reports `None`; the caller keeps the unrefined
    /// result. A backend whose unifier changes nothing still answers with the
    /// (rebuilt) shape and an all-identity history.
    fn refine(&self, _shape: &Shape) -> Option<OpResult> {
        None
    }

    /// Offset a face or a wire by `distance` in the plane it lies in
    /// (`Shape.makeOffset` / `Shape.makeOffset2D`).
    ///
    /// `join` is upstream's `JoinType` (0 = arc, 1 = tangent, 2 = intersection).
    /// The default reports the operation as unsupported.
    fn make_offset(&self, _shape: &Shape, _distance: f64, _join: i32) -> Result<Shape, GeomError> {
        Err(unsupported("make_offset"))
    }

    /// Offset `shape` in the plane it lies in, completing the result the way
    /// upstream's `Shape.makeOffset2D` does.
    ///
    /// `join` is upstream's `JoinType` (0 = arc, 1 = tangent, 2 = intersection);
    /// `fill` closes the band between the source and its offset; `open_result`
    /// keeps an open wire's offset open; and `intersection` selects upstream's
    /// collective compound handling (the children of a compound share one offset
    /// instead of being offset independently). The default reports the operation
    /// as unsupported.
    fn offset_2d(
        &self,
        _shape: &Shape,
        _offset: f64,
        _join: i32,
        _fill: bool,
        _open_result: bool,
        _intersection: bool,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("offset_2d"))
    }

    /// Hollow a solid by `thickness`, leaving `closing_faces` open
    /// (`Shape.makeThickness`).
    fn make_thickness(
        &self,
        _shape: &Shape,
        _closing_faces: &[Shape],
        _thickness: f64,
        _tolerance: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_thickness"))
    }

    /// The intersection of `a` and `b` (`Shape.section`).
    fn section(&self, _a: &Shape, _b: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("section"))
    }

    /// Project `tools` onto `shape` (`Shape.project`).
    ///
    /// The kernel projects each tool along the target's normal; a backend may
    /// restrict this to planar targets. The default reports the operation as
    /// unsupported.
    fn project(&self, _shape: &Shape, _tools: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("project"))
    }

    /// Project `tool` onto `target` along `direction` (`Shape.makeParallelProjection`)
    /// or from the viewpoint `direction` (`Shape.makePerspectiveProjection`).
    ///
    /// `self` is the projection target and `tool` is the shape that is projected,
    /// matching upstream's `shape.makeParallelProjection(tool, direction)`. The
    /// default reports the operation as unsupported.
    fn project_shape(
        &self,
        _target: &Shape,
        _tool: &Shape,
        _direction: Vector3,
        _parallel: bool,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("project_shape"))
    }

    /// The wires where `shape` meets the plane with normal `direction` that is
    /// `distance` from the origin along that normal (`Shape.slice`).
    fn slice(
        &self,
        _shape: &Shape,
        _direction: Vector3,
        _distance: f64,
    ) -> Result<Vec<Shape>, GeomError> {
        Err(unsupported("slice"))
    }

    /// General fuse of `shapes`: the combined shape and, for each input, the
    /// parts it was split into (`Shape.generalFuse`).
    ///
    /// `tolerance` is the fuzzy value upstream's `fuzzy_value` argument carries; `0`
    /// leaves the kernel's own confusion tolerance in charge.
    fn general_fuse(
        &self,
        _shapes: &[Shape],
        _tolerance: f64,
    ) -> Result<(Shape, Vec<Vec<Shape>>), GeomError> {
        Err(unsupported("general_fuse"))
    }

    /// Split `shape` with `tools` (`Part.makeSplitShape`).
    ///
    /// Each pair is `(splitting shape, face being split)`: an edge or wire cuts
    /// the face it lies on. Returns upstream's two groups: the pieces generated
    /// directly by the split (`DirectLeft`) and the pieces left over (`Left`). A
    /// backend without a shape-splitting feature reports the operation as
    /// unsupported.
    fn split_shape(
        &self,
        _shape: &Shape,
        _tools: &[(Shape, Shape)],
        _check_interior: bool,
    ) -> Result<(Vec<Shape>, Vec<Shape>), GeomError> {
        Err(unsupported("split_shape"))
    }

    /// The tight bounds from `BRepBndLib::AddOptimal`
    /// (`Shape.optimalBoundingBox`).
    fn optimal_bounds(
        &self,
        _shape: &Shape,
        _use_triangulation: bool,
        _use_tolerance: bool,
    ) -> Option<(Vector3, Vector3)> {
        None
    }

    /// Whether two shapes are the same sub-shape, ignoring orientation
    /// (`TopoDS_Shape::IsSame`). The default compares handle identity.
    fn same_shape(&self, a: &Shape, b: &Shape) -> bool {
        a.is_same(b)
    }

    /// The topological kind of `shape`, when the backend can name it.
    ///
    /// A stored element name keeps its own kind. An operation may record the geometry
    /// it **generated from** an input under that input's name — a fillet's round is
    /// generated by the edge it consumed — and that is provenance, not a reference: a
    /// caller asking for `Edge1` must not be handed a face. Resolution uses this to
    /// refuse the substitution. `None` (the default) means "no opinion", and a mapped
    /// shape is accepted as before.
    fn element_kind(&self, _shape: &Shape) -> Option<ElementKind> {
        None
    }

    /// A deep copy of `shape` (FreeCAD `Shape.copy`): the same geometry and
    /// location in a **new** TShape, so the result is no longer `same_shape` with
    /// the source. The default clones the handle, which is correct for a backend
    /// whose shapes are immutable values.
    fn copy_shape(&self, shape: &Shape) -> Result<Shape, GeomError> {
        Ok(shape.clone())
    }

    /// A hash consistent with [`same_shape`](Self::same_shape): the same TShape
    /// and location hash alike whatever the orientation. The default reports the
    /// operation as unsupported.
    fn shape_hash(&self, _shape: &Shape) -> Result<u64, GeomError> {
        Err(unsupported("shape_hash"))
    }

    /// Serialise `shape` to the kernel's ASCII BREP text (`Shape.dumps`).
    ///
    /// The default reports the operation as unsupported, so a backend that cannot
    /// round-trip a shape refuses by name rather than answering empty text.
    fn brep_string(&self, _shape: &Shape) -> Result<String, GeomError> {
        Err(unsupported("brep_string"))
    }

    /// Read a shape from ASCII BREP text (`Shape.loads`).
    ///
    /// The default reports the operation as unsupported.
    fn from_brep_string(&self, _brep: &str) -> Result<Shape, GeomError> {
        Err(unsupported("from_brep_string"))
    }

    /// Build a compound of triangular faces from `points` and `facets`, optionally
    /// sewing them (`Shape.makeShapeFromMesh`).
    ///
    /// A facet index outside `points` is skipped. The default reports the operation
    /// as unsupported.
    fn make_shape_from_mesh(
        &self,
        _points: &[Vector3],
        _facets: &[[usize; 3]],
        _tolerance: f64,
        _sew: bool,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_shape_from_mesh"))
    }

    /// The `BRepTools::Dump` text of a shape (`Shape.dumpToString`). The default
    /// reports the operation as unsupported.
    fn dump_string(&self, _shape: &Shape) -> Result<String, GeomError> {
        Err(unsupported("dump_string"))
    }

    /// Serialise `shape` to the kernel's **binary** BREP format
    /// (`Shape.exportBinary`). The default reports the operation as unsupported.
    fn brep_binary(&self, _shape: &Shape) -> Result<Vec<u8>, GeomError> {
        Err(unsupported("brep_binary"))
    }

    /// Read a shape from the kernel's binary BREP bytes (`Shape.importBinary`). The
    /// default reports the operation as unsupported.
    fn from_brep_binary(&self, _bytes: &[u8]) -> Result<Shape, GeomError> {
        Err(unsupported("from_brep_binary"))
    }

    /// Serialise `shape` to STEP bytes (`Shape.exportStep`). The default reports the
    /// operation as unsupported.
    fn step_bytes(&self, _shape: &Shape) -> Result<Vec<u8>, GeomError> {
        Err(unsupported("step_bytes"))
    }

    /// Read a shape from STEP bytes (`Part.read` / `Shape.importStep`). The default
    /// reports the operation as unsupported.
    fn from_step_bytes(&self, _bytes: &[u8]) -> Result<Shape, GeomError> {
        Err(unsupported("from_step_bytes"))
    }

    /// Serialise `shape` to IGES bytes (`Shape.exportIges`). The default reports the
    /// operation as unsupported.
    fn iges_bytes(&self, _shape: &Shape) -> Result<Vec<u8>, GeomError> {
        Err(unsupported("iges_bytes"))
    }

    /// Read a shape from IGES bytes (`Part.read` / `Shape.importIges`). The default
    /// reports the operation as unsupported.
    fn from_iges_bytes(&self, _bytes: &[u8]) -> Result<Shape, GeomError> {
        Err(unsupported("from_iges_bytes"))
    }

    /// Sweep `profile` along `spine` (`Shape.makeEvolved`). `join` is upstream's
    /// `GeomAbs_JoinType` index (0 arc, 1 tangent, 2 intersection). The default
    /// reports the operation as unsupported.
    #[allow(clippy::too_many_arguments)]
    fn make_evolved(
        &self,
        _spine: &Shape,
        _profile: &Shape,
        _join: i32,
        _axe_profile: bool,
        _solid: bool,
        _profile_on_spine: bool,
        _tolerance: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_evolved"))
    }

    /// The reflect (outline) lines of `shape` seen from a view (`Shape.reflectLines`).
    /// The default reports the operation as unsupported.
    #[allow(clippy::too_many_arguments)]
    fn reflect_lines(
        &self,
        _shape: &Shape,
        _view: Vector3,
        _position: Vector3,
        _up: Vector3,
        _edge_type: &str,
        _visible: bool,
        _on_shape: bool,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("reflect_lines"))
    }

    /// The number of sub-shapes of `kind` (`Shape.countElement`).
    ///
    /// `kind` is upstream's shape-type spelling (`Face`, `Edge`, `Vertex`,
    /// `Wire`, `Shell`, `Solid`, `Compound`, `CompSolid`); a spelling the
    /// backend does not know counts zero. The default reports the operation as
    /// unsupported, so a backend that cannot enumerate sub-shapes fails
    /// explicitly.
    fn count_sub_shapes(&self, _shape: &Shape, _kind: &str) -> Result<usize, GeomError> {
        Err(unsupported("count_sub_shapes"))
    }

    /// The immediate sub-shapes of `shape` (`TopoDS_Iterator`), one topological
    /// level down: a compound reports its members, a solid its shell, a shell its
    /// faces, a face its wires, a wire its edges, an edge its vertices.
    ///
    /// This is upstream's `TopoShape::getSubTopoShapes()`, and what a
    /// multi-boolean flattens a single compound argument into. Unlike
    /// [`sub_shapes_of_type`](Self::sub_shapes_of_type), it never recurses and
    /// never filters by kind. The default reports none.
    fn children(&self, _shape: &Shape) -> Vec<Shape> {
        Vec::new()
    }

    /// Whether an edge is degenerate (`BRep_Tool::Degenerated`): its 3D curve
    /// collapses to a point, as at a cone apex or a sphere pole.
    ///
    /// The default reports the operation as unsupported.
    fn is_degenerate(&self, _edge: &Shape) -> Result<bool, GeomError> {
        Err(unsupported("is_degenerate"))
    }

    /// Whether `edge` is a seam of `face` (`BRep_Tool::IsClosed(edge, face)`):
    /// the edge has two pcurves in the face because the surface is closed.
    ///
    /// The default reports the operation as unsupported.
    fn is_seam(&self, _edge: &Shape, _face: &Shape) -> Result<bool, GeomError> {
        Err(unsupported("is_seam"))
    }

    /// The parameter range `(first, last)` of an edge (`BRep_Tool::Range`).
    ///
    /// The default reports the operation as unsupported.
    fn edge_parameter_range(&self, _edge: &Shape) -> Result<(f64, f64), GeomError> {
        Err(unsupported("edge_parameter_range"))
    }

    /// The parameter bounds of a face's boundary in its surface's UV space,
    /// `(u0, u1, v0, v1)` (`BRepTools::UVBounds`).
    ///
    /// The default reports the operation as unsupported.
    fn face_parameter_range(&self, _face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        Err(unsupported("face_parameter_range"))
    }

    /// The minimum distance between two shapes and the closest point on each
    /// (`Shape.distToShape`, `BRepExtrema_DistShapeShape`).
    ///
    /// [`ShapeDistance::first`](ShapeDistance) lies on the first shape and
    /// [`second`](ShapeDistance::second) on the second.
    ///
    /// The default reports the operation as unsupported.
    fn dist_to_shape(&self, _first: &Shape, _second: &Shape) -> Result<ShapeDistance, GeomError> {
        Err(unsupported("dist_to_shape"))
    }

    /// Whether `shape` is closed (`Shape.isClosed`).
    ///
    /// Upstream defines this per shape type: a solid or comp-solid when every
    /// shell is closed; a shell, wire or edge (and a face or vertex) via
    /// `BRep_Tool::IsClosed`; and a compound when every shell, and every face,
    /// wire, edge and vertex not contained in a higher element, is closed.
    ///
    /// The default reports the operation as unsupported.
    fn is_closed(&self, _shape: &Shape) -> Result<bool, GeomError> {
        Err(unsupported("is_closed"))
    }

    /// The shape's geometric tolerance (`Shape.getTolerance`).
    ///
    /// The default reports the operation as unsupported.
    fn shape_tolerance(&self, _shape: &Shape) -> Result<f64, GeomError> {
        Err(unsupported("shape_tolerance"))
    }

    /// Whether `point` lies inside `shape` (`Shape.isInside`).
    ///
    /// Upstream's rule is not uniform: a vertex, edge, wire or face answers with
    /// the point-to-shape distance (`BRepExtrema_DistShapeShape`), so a point on
    /// the element is inside; every other shape is classified with
    /// `BRepClass3d_SolidClassifier`, where `check_face` promotes a point the
    /// classifier reports on the boundary (`IsOnAFace`) to inside.
    ///
    /// The default reports the operation as unsupported.
    fn is_inside(
        &self,
        _shape: &Shape,
        _point: Vector3,
        _tolerance: f64,
        _check_face: bool,
    ) -> Result<bool, GeomError> {
        Err(unsupported("is_inside"))
    }

    /// Whether two shapes share the same TShape, whatever their locations and
    /// orientations (`TopoDS_Shape::IsPartner`, `Shape.isPartner`).
    ///
    /// Contrast [`same_shape`](Self::same_shape), which also compares the
    /// location. The default reports the operation as unsupported.
    fn is_partner(&self, _a: &Shape, _b: &Shape) -> Result<bool, GeomError> {
        Err(unsupported("is_partner"))
    }

    /// A copy of `shape` with the complement of its orientation
    /// (`TopoDS_Shape::Complement`, `Shape.complement`): `Forward`↔`Reversed`
    /// and `Internal`↔`External`, unlike [`reversed`](Self::reversed) which only
    /// toggles the first pair.
    ///
    /// The default reports the operation as unsupported.
    fn complement(&self, _shape: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("complement"))
    }

    /// Apply a general affine matrix to the **underlying geometry** and return a
    /// new shape (`Shape.transformGeometry`, `BRepBuilderAPI_GTransform`).
    ///
    /// The source is never modified: upstream copies it before transforming
    /// (`BRepBuilderAPI_Copy`), because `gp_GTrsf` rejects a non-orthogonal
    /// transform on a shared shape. `copy` is upstream's flag for whether the
    /// transformed copy is itself duplicated; either way the result is a distinct
    /// shape.
    ///
    /// The default reports the operation as unsupported.
    fn transform_geometry(
        &self,
        _shape: &Shape,
        _matrix: &Matrix4,
        _copy: bool,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("transform_geometry"))
    }

    /// The average (`mode == 0`), maximum (`mode > 0`) or minimum (`mode < 0`)
    /// tolerance over the shape's sub-shapes (`Shape.globalTolerance`,
    /// `ShapeAnalysis_ShapeTolerance`).
    ///
    /// The default reports the operation as unsupported.
    fn global_tolerance(&self, _shape: &Shape, _mode: i32) -> Result<f64, GeomError> {
        Err(unsupported("global_tolerance"))
    }

    /// Enforce `value` as the tolerance of every sub-shape `kind` selects
    /// (`Shape.fixTolerance`, `ShapeFix_ShapeTolerance::SetTolerance`).
    ///
    /// This mutates the sub-shape tolerances of `shape` in place, exactly as the
    /// kernel fixer does; the shape handle itself is unchanged.
    ///
    /// The default reports the operation as unsupported.
    fn fix_tolerance(
        &self,
        _shape: &Shape,
        _value: f64,
        _kind: ToleranceKind,
    ) -> Result<(), GeomError> {
        Err(unsupported("fix_tolerance"))
    }

    /// Repair `shape` with the kernel's shape fixer (`Shape.fix`).
    ///
    /// `precision` is the working precision, and `min_tolerance`/`max_tolerance`
    /// bound the tolerances the fixer may apply. The answer is a **new** shape
    /// (`ShapeFix_Shape` may rebuild sub-shapes), so this is not an in-place edit.
    ///
    /// The default reports the operation as unsupported.
    fn fix_shape(
        &self,
        _shape: &Shape,
        _precision: f64,
        _min_tolerance: f64,
        _max_tolerance: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("fix_shape"))
    }

    /// Limit the tolerances of the sub-shapes `kind` selects
    /// (`Shape.limitTolerance`, `ShapeFix_ShapeTolerance::LimitTolerance`).
    ///
    /// `tmax == tmin` forces that value, `tmin == 0` caps at `tmax`, and
    /// `tmax < tmin` raises the minimum to `tmin`. Returns whether any tolerance
    /// changed. The default reports the operation as unsupported.
    fn limit_tolerance(
        &self,
        _shape: &Shape,
        _tmin: f64,
        _tmax: f64,
        _kind: ToleranceKind,
    ) -> Result<bool, GeomError> {
        Err(unsupported("limit_tolerance"))
    }

    /// The sub-shapes whose tolerance lies within `[minimum, maximum]`
    /// (`Shape.inTolerance`, `ShapeAnalysis_ShapeTolerance::InTolerance`).
    ///
    /// The default reports the operation as unsupported.
    fn tolerance_in(
        &self,
        _shape: &Shape,
        _minimum: f64,
        _maximum: f64,
        _kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        Err(unsupported("tolerance_in"))
    }

    /// The sub-shapes whose tolerance is greater than `value`
    /// (`Shape.overTolerance`, `ShapeAnalysis_ShapeTolerance::OverTolerance`).
    ///
    /// The default reports the operation as unsupported.
    fn tolerance_over(
        &self,
        _shape: &Shape,
        _value: f64,
        _kind: ToleranceKind,
    ) -> Result<Vec<Shape>, GeomError> {
        Err(unsupported("tolerance_over"))
    }

    /// Sort the edges of `shape` into wires (`Shape.makeWires`).
    ///
    /// The result is a compound of every wire found, even when there is only one,
    /// matching upstream's `TopoShape::makeWires`. `op` is accepted for signature
    /// compatibility (upstream only uses it to label the element map, which this
    /// seam does not build here); `tolerance` is the `ShapeFix_Wire` precision.
    ///
    /// The default reports the operation as unsupported.
    fn make_wires(
        &self,
        _shape: &Shape,
        _op: &str,
        _tolerance: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_wires"))
    }

    /// Remove the internal wires (holes) whose area is below `minimum_area`
    /// (`Shape.removeInternalWires`, `ShapeUpgrade_RemoveInternalWires`).
    ///
    /// Returns the resulting shape and whether the kernel reports that it
    /// performed a removal — upstream's `Perform()` flag, which is `false` when
    /// there was nothing to remove even though the returned shape is still valid.
    ///
    /// The default reports the operation as unsupported.
    fn remove_internal_wires(
        &self,
        _shape: &Shape,
        _minimum_area: f64,
    ) -> Result<(Shape, bool), GeomError> {
        Err(unsupported("remove_internal_wires"))
    }

    /// Remove `faces` from `shape` and heal the gap their neighbours leave
    /// (`Shape.defeaturing`, `BRepAlgoAPI_Defeaturing`).
    ///
    /// The answer is a **new** shape; the source is never edited. The default
    /// reports the operation as unsupported.
    fn defeature(&self, _shape: &Shape, _faces: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("defeature"))
    }

    /// The shape as a **binary STL** (`Shape.exportStl`), meshed with
    /// `deflection`.
    ///
    /// The kernel owns the encoding, like [`save_shape`](Self::save_shape); the
    /// caller only writes the bytes. Upstream writes binary STL through
    /// `StlAPI_Writer` after meshing with `BRepMesh_IncrementalMesh`, and the
    /// angular deflection is derived from the linear one.
    ///
    /// The default reports the operation as unsupported.
    fn stl_bytes(&self, _shape: &Shape, _deflection: f64) -> Result<Vec<u8>, GeomError> {
        Err(unsupported("stl_bytes"))
    }

    /// The 3D point of an edge at curve parameter `t` (`Edge.valueAt`,
    /// `BRepAdaptor_Curve::Value`). A non-edge is invalid input.
    ///
    /// The default reports the operation as unsupported.
    fn edge_value_at(&self, _edge: &Shape, _t: f64) -> Result<Vector3, GeomError> {
        Err(unsupported("edge_value_at"))
    }

    /// The curvature of an edge's curve at parameter `t` (`Edge.curvatureAt`,
    /// `BRepLProp_CLProps::Curvature`).
    ///
    /// The default reports the operation as unsupported.
    fn edge_curvature_at(&self, _edge: &Shape, _t: f64) -> Result<f64, GeomError> {
        Err(unsupported("edge_curvature_at"))
    }

    /// The centre of curvature of an edge's curve at `t`
    /// (`Edge.centerOfCurvatureAt`), the point `P(t) + N(t) / k(t)`. It is
    /// undefined where the curvature vanishes (a straight edge).
    ///
    /// The default reports the operation as unsupported.
    fn edge_center_of_curvature_at(&self, _edge: &Shape, _t: f64) -> Result<Vector3, GeomError> {
        Err(unsupported("edge_center_of_curvature_at"))
    }

    /// The derivative of order `order` (1, 2 or 3) of an edge's curve at `t`
    /// (`Edge.derivative1At`, `derivative2At`, `derivative3At`).
    ///
    /// The default reports the operation as unsupported.
    fn edge_derivative_at(
        &self,
        _edge: &Shape,
        _t: f64,
        _order: i32,
    ) -> Result<Vector3, GeomError> {
        Err(unsupported("edge_derivative_at"))
    }

    /// The vertex an edge starts at in its own orientation (`Edge.firstVertex`,
    /// `TopExp::FirstVertex` with the edge orientation applied).
    ///
    /// The default reports the operation as unsupported.
    fn edge_first_vertex(&self, _edge: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("edge_first_vertex"))
    }

    /// The vertex an edge ends at in its own orientation (`Edge.lastVertex`).
    ///
    /// The default reports the operation as unsupported.
    fn edge_last_vertex(&self, _edge: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("edge_last_vertex"))
    }

    /// Sample an edge into points (`Edge.discretize`).
    ///
    /// `mode` is upstream's keyword choice: `0` = `Number` (uniform arc-length
    /// abscissa points), `1` = `Distance` (uniform arc-length spacing), `2` =
    /// `Deflection` (uniform sagitta), `3` = `Angular`/`Curvature` (tangential
    /// deflection; `value` is the angular step, `curvature` the linear one, and
    /// `minimum` the least number of points). `first`/`last` trim the span.
    ///
    /// The default reports the operation as unsupported.
    fn edge_discretize(
        &self,
        _edge: &Shape,
        _mode: i32,
        _value: f64,
        _curvature: f64,
        _minimum: i32,
        _first: f64,
        _last: f64,
    ) -> Result<Vec<Vector3>, GeomError> {
        Err(unsupported("edge_discretize"))
    }

    /// The curve parameter `length` along the edge from its first parameter
    /// (`Edge.getParameterByLength`, `GCPnts_AbscissaPoint`).
    ///
    /// A negative length counts back from the end; a length outside the edge
    /// reports an error. `tolerance` is upstream's accuracy argument.
    ///
    /// The default reports the operation as unsupported.
    fn edge_parameter_by_length(
        &self,
        _edge: &Shape,
        _length: f64,
        _tolerance: f64,
    ) -> Result<f64, GeomError> {
        Err(unsupported("edge_parameter_by_length"))
    }

    /// The boundary edges of a shell that have only one adjacent face
    /// (`Shell.getFreeEdges`, `ShapeAnalysis_Shell`), as a compound.
    ///
    /// The default reports the operation as unsupported.
    fn shell_free_edges(&self, _shell: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("shell_free_edges"))
    }

    /// Interpolate a B-spline surface through a row-major grid of points
    /// (`BSplineSurface.interpolate`, `GeomAPI_PointsToBSplineSurface`).
    ///
    /// `rows` is indexed `[u][v]`: `rows[0]` is the first row of points, and the
    /// grid must have at least two rows and two points per row. The default
    /// reports the operation as unsupported.
    fn bspline_surface_interpolate(
        &self,
        _rows: &[Vec<Vector3>],
    ) -> Result<BsplineSurfaceData, GeomError> {
        Err(unsupported("bspline_surface_interpolate"))
    }

    /// The face of the interpolating B-spline surface through `rows`
    /// (`BSplineSurface.toShape`).
    ///
    /// The default reports the operation as unsupported.
    fn bspline_surface_face(&self, _rows: &[Vec<Vector3>]) -> Result<Shape, GeomError> {
        Err(unsupported("bspline_surface_face"))
    }

    /// The 3D point of a face at surface parameters `(u, v)` (`Face.valueAt`,
    /// `BRepAdaptor_Surface::Value`). A non-face is invalid input.
    ///
    /// The default reports the operation as unsupported.
    fn face_value_at(&self, _face: &Shape, _u: f64, _v: f64) -> Result<Vector3, GeomError> {
        Err(unsupported("face_value_at"))
    }

    /// The outward unit surface normal of a face at `(u, v)` (`Face.normalAt`).
    ///
    /// The default reports the operation as unsupported.
    fn face_normal_at(&self, _face: &Shape, _u: f64, _v: f64) -> Result<Vector3, GeomError> {
        Err(unsupported("face_normal_at"))
    }

    /// The `(min, max)` principal curvatures of a face at `(u, v)`
    /// (`Face.curvatureAt`).
    ///
    /// The default reports the operation as unsupported.
    fn face_curvature_at(
        &self,
        _face: &Shape,
        _u: f64,
        _v: f64,
    ) -> Result<(f64, f64), GeomError> {
        Err(unsupported("face_curvature_at"))
    }

    /// The two partial derivatives `(∂P/∂u, ∂P/∂v)` of order `order` (1 or 2) of
    /// a face's surface at `(u, v)` (`Face.derivative1At`, `derivative2At`).
    ///
    /// The default reports the operation as unsupported.
    fn face_derivative_at(
        &self,
        _face: &Shape,
        _u: f64,
        _v: f64,
        _order: i32,
    ) -> Result<(Vector3, Vector3), GeomError> {
        Err(unsupported("face_derivative_at"))
    }

    /// The curve an edge follows in a face's `(u, v)` space
    /// (`Face.curveOnSurface`, `BRep_Tool::CurveOnSurface`), or `None` when the
    /// pair has no pcurve.
    ///
    /// The default reports the operation as unsupported.
    fn face_curve_on_surface(
        &self,
        _face: &Shape,
        _edge: &Shape,
    ) -> Result<Option<Bspline2dData>, GeomError> {
        Err(unsupported("face_curve_on_surface"))
    }

    /// The `(u, v)` nodes of a face's triangulation (`Face.getUVNodes`,
    /// `BRep_Tool::Triangulation` + `Poly_Triangulation::UVNode`). A face with no
    /// triangulation, or one whose triangulation has no UV nodes, is an error.
    ///
    /// The default reports the operation as unsupported.
    fn face_uv_nodes(&self, _face: &Shape) -> Result<Vec<(f64, f64)>, GeomError> {
        Err(unsupported("face_uv_nodes"))
    }

    /// Whether surface parameters `(u, v)` lie inside a face's trimmed domain
    /// (`Face.isPartOfDomain`, `BRepTopAdaptor_FClass2d`).
    ///
    /// The default reports the operation as unsupported.
    fn face_is_part_of_domain(
        &self,
        _face: &Shape,
        _u: f64,
        _v: f64,
    ) -> Result<bool, GeomError> {
        Err(unsupported("face_is_part_of_domain"))
    }

    /// A repaired copy of a face (`Face.validate`, `ShapeFix_Face`). A valid face
    /// is returned unchanged.
    ///
    /// The default reports the operation as unsupported.
    fn face_validate(&self, _face: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("face_validate"))
    }

    /// The untrimmed parameter bounds `(u1, u2, v1, v2)` of a face's underlying
    /// surface (`Geom_Surface::Bounds`).
    ///
    /// The default reports the operation as unsupported.
    fn surface_bounds(&self, _face: &Shape) -> Result<(f64, f64, f64, f64), GeomError> {
        Err(unsupported("surface_bounds"))
    }

    /// A face's surface periodicity as `(is_u_periodic, is_v_periodic, u_period,
    /// v_period)` (`Geom_Surface::IsUPeriodic` and friends).
    ///
    /// The default reports the operation as unsupported.
    fn surface_periodicity(
        &self,
        _face: &Shape,
    ) -> Result<(bool, bool, f64, f64), GeomError> {
        Err(unsupported("surface_periodicity"))
    }

    /// The `(u, v)` of `point` on a face's surface (`GeomSurface.parameter`,
    /// `ShapeAnalysis_Surface::ValueOfUV`).
    ///
    /// The default reports the operation as unsupported.
    fn surface_parameter(
        &self,
        _face: &Shape,
        _point: Vector3,
    ) -> Result<(f64, f64), GeomError> {
        Err(unsupported("surface_parameter"))
    }

    /// The `(min, max)` principal curvatures of a face's surface at `(u, v)`
    /// (`GeomSurface.curvature`).
    ///
    /// The default reports the operation as unsupported.
    fn surface_curvature(
        &self,
        _face: &Shape,
        _u: f64,
        _v: f64,
    ) -> Result<(f64, f64), GeomError> {
        Err(unsupported("surface_curvature"))
    }

    /// The unit normal of a face's **underlying surface** at `(u, v)`, without
    /// the face orientation applied (`GeomSurface.normal`). Contrast
    /// [`face_normal_at`](Self::face_normal_at), which is the outward face normal.
    ///
    /// The default reports the operation as unsupported.
    fn surface_normal(
        &self,
        _face: &Shape,
        _u: f64,
        _v: f64,
    ) -> Result<Vector3, GeomError> {
        Err(unsupported("surface_normal"))
    }

    /// Whether two shapes are equal (`TopoDS_Shape::IsEqual`): they share the
    /// same TShape and location **and** have the same orientation. Contrast
    /// [`same_shape`](Self::same_shape), which ignores orientation.
    ///
    /// The default reports the operation as unsupported.
    fn is_equal(&self, _a: &Shape, _b: &Shape) -> Result<bool, GeomError> {
        Err(unsupported("is_equal"))
    }

    /// The shape's orientation (`Shape.Orientation`).
    fn orientation(&self, _shape: &Shape) -> Option<&'static str> {
        None
    }

    /// A copy of `shape` with the reversed orientation (`Shape.reversed`).
    fn reversed(&self, _shape: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("reversed"))
    }

    /// Split an edge at `parameters` (`Edge.split`), returning a chain of edges
    /// in parameter order.
    ///
    /// The parameters are curve parameters on the edge's basis curve, as
    /// upstream's `Edge.split` takes them; they must lie strictly inside the
    /// edge's range. The original edge is not modified. The default reports the
    /// operation as unsupported.
    fn split_edge(&self, _edge: &Shape, _parameters: &[f64]) -> Result<Shape, GeomError> {
        Err(unsupported("split_edge"))
    }

    /// A copy of `shape` with the given sub-shapes removed
    /// (`Shape.removeShape`).
    fn remove_shapes(&self, _shape: &Shape, _shapes: &[Shape]) -> Result<Shape, GeomError> {
        Err(unsupported("remove_shapes"))
    }

    /// A copy of `shape` with each `from` sub-shape replaced by its `to`
    /// (`Shape.replaceShape`).
    fn replace_shapes(
        &self,
        _shape: &Shape,
        _replacements: &[(Shape, Shape)],
    ) -> Result<Shape, GeomError> {
        Err(unsupported("replace_shapes"))
    }

    /// Round the given edges of `shape`.
    fn fillet(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, GeomError>;

    /// Round `edges` with a radius that runs from `start_radii[i]` to
    /// `end_radii[i]` along the i-th edge (upstream's variable-radius
    /// `Shape.makeFillet`).
    ///
    /// The default refuses: a backend that cannot build a variable fillet must say
    /// so rather than answer a constant-radius shape for a variable request.
    fn fillet_variable(
        &self,
        _shape: &Shape,
        _edges: &[Shape],
        _start_radii: &[f64],
        _end_radii: &[f64],
    ) -> Result<Shape, GeomError> {
        Err(unsupported("fillet_variable"))
    }

    /// An exact circular or conical helix edge, as `Part.makeHelix`.
    ///
    /// `angle` is the cone's half angle in degrees (zero selects a cylinder) and
    /// `left` the handedness. The default refuses: a backend that cannot build the
    /// analytic edge must say so rather than approximate it.
    fn make_helix(
        &self,
        _pitch: f64,
        _height: f64,
        _radius: f64,
        _angle: f64,
        _left: bool,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_helix"))
    }

    /// A thread solid: two thread-profile wires lofted on coaxial cylinders of
    /// `radius` and `radius + depth`, as `Part.makeThread`.
    ///
    /// The default refuses: a backend that cannot build the loft must say so.
    fn make_thread(
        &self,
        _pitch: f64,
        _depth: f64,
        _height: f64,
        _radius: f64,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("make_thread"))
    }

    /// `shape` with `sub` removed (upstream `Shape.removeShape`).
    fn remove_shape(&self, _shape: &Shape, _sub: &Shape) -> Result<Shape, GeomError> {
        Err(unsupported("remove_shape"))
    }

    /// `shape` with `from` replaced by `to` (upstream `Shape.replaceShape`).
    fn replace_shape(
        &self,
        _shape: &Shape,
        _from: &Shape,
        _to: &Shape,
    ) -> Result<Shape, GeomError> {
        Err(unsupported("replace_shape"))
    }

    /// Apply a placement (transform) to `shape`.
    fn place(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError>;

    /// `shape` moved by `placement`, sharing the source geometry where the kernel can.
    ///
    /// A placement **write** uses this rather than [`place`](Self::place): it happens on
    /// every move, and duplicating the geometry to record where it went is the whole cost
    /// of the edit — 374 ms for the 900a assembly's larger bodies. The result is
    /// geometrically identical; only the representation differs (OCCT attaches a
    /// `TopLoc_Location` instead of rebuilding every face). Tessellation applies the
    /// location and shape identity is still per-handle, so nothing downstream can tell.
    ///
    /// The default falls back to a placing copy, which is correct for any backend that
    /// has no cheaper representation.
    fn moved(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        self.place(shape, placement)
    }

    /// Apply a 4x4 matrix to `shape` (`Shape.transformed`).
    fn transform(&self, _shape: &Shape, _matrix: &Matrix4) -> Result<Shape, GeomError> {
        Err(unsupported("transform"))
    }

    /// Apply a general (affine) 4x4 matrix to `shape`.
    ///
    /// [`transform`](GeometryBackend::transform) installs a `gp_Trsf`, which is a
    /// similarity and therefore cannot express shear or a non-uniform scale. A
    /// caller that needs those (an `App::Link` with a non-uniform
    /// `ScaleVector`) uses this operation instead, which OCCT implements with
    /// `BRepBuilderAPI_GTransform`. The matrix's last row must be `(0, 0, 0, 1)`.
    ///
    /// The default reports the operation as unsupported, so a backend that only
    /// has the similarity path keeps compiling and fails explicitly instead of
    /// silently dropping the non-uniform part of the transform.
    fn general_transform(&self, _shape: &Shape, _matrix: &Matrix4) -> Result<Shape, GeomError> {
        Err(unsupported("general_transform"))
    }

    /// Resolve a stable sub-element name against `shape`, if it still exists.
    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape>;

    /// Serialise a shape for persistence. Core stores the bytes verbatim and never
    /// interprets them; the kernel owns the encoding (OCCT writes BREP).
    fn save_shape(&self, shape: &Shape) -> Vec<u8>;

    /// Reconstruct a shape from [`save_shape`](GeometryBackend::save_shape) bytes,
    /// or `None` if they are not valid.
    fn load_shape(&self, bytes: &[u8]) -> Option<Shape>;

    /// The operations this backend implements.
    ///
    /// The default is [`Capabilities::empty`], so a backend opts in explicitly and a
    /// host can decide which manipulators to offer without probing with failures.
    fn capabilities(&self) -> Capabilities {
        Capabilities::empty()
    }

    /// Tessellate `shape` for display, tagging every triangle and segment with the
    /// part id of the sub-element it belongs to.
    ///
    /// The default reports the operation as unsupported; a backend that returns
    /// [`Capabilities::TESSELLATION`] must implement it.
    fn tessellate(
        &self,
        _shape: &Shape,
        _options: &TessellationOptions,
    ) -> Result<Tessellation, GeomError> {
        Err(unsupported("tessellation"))
    }

    /// Enumerate the sub-elements of `kind`, in the kernel's own order.
    ///
    /// Position `i` in the result is the element whose name is `format!("{}{}",
    /// kind.prefix(), i + 1)`, so a positional name round-trips through
    /// [`resolve`](GeometryBackend::resolve).
    fn elements(&self, _shape: &Shape, _kind: ElementKind) -> Vec<ElementRef> {
        Vec::new()
    }

    /// The sub-elements of `kind` that contain (or are contained by) `element` — the
    /// faces of an edge, the edges of a face, and so on.
    fn ancestors(
        &self,
        _shape: &Shape,
        _element: &ElementRef,
        _kind: ElementKind,
    ) -> Vec<ElementRef> {
        Vec::new()
    }

    /// How smoothly `a` and `b` meet, when they are adjacent.
    fn continuity(&self, _shape: &Shape, _a: &ElementRef, _b: &ElementRef) -> Option<Continuity> {
        None
    }

    /// Chamfer `edges`.
    ///
    /// `d2` is `None` for a symmetric chamfer and `Some(distance)` for the
    /// two-distance form, where `d1` and `d2` are measured on the two adjacent
    /// faces.
    fn chamfer(
        &self,
        _shape: &Shape,
        _edges: &[ElementRef],
        _d1: f64,
        _d2: Option<f64>,
    ) -> Result<OpResult, GeomError> {
        Err(unsupported("chamfer"))
    }

    /// Apply one `Geom_BSplineCurve` mutator to `curve` and return the edited
    /// curve, rebuilt from the state the kernel reports.
    ///
    /// The curve is a value: the backend must not share a mutable `Geom_*`
    /// handle with a shape an edge already owns, and must read the edited state
    /// back rather than assuming the mathematical result. Backends that do not
    /// carry an editable B-spline return [`unsupported`] (the default).
    fn bspline_edit(
        &self,
        _curve: &ferrocad_curves::NurbsCurve,
        _edit: &BsplineEdit,
    ) -> Result<ferrocad_curves::NurbsCurve, GeomError> {
        Err(unsupported("bspline_edit"))
    }

    /// A short name for the kernel, used in [`StandardFailureRecord`].
    ///
    /// Defaults to `"unknown"`; a backend that has a name overrides it. This is
    /// metadata for a failure report, not an operation, so it is not on the wire.
    fn kernel_name(&self) -> &'static str {
        "unknown"
    }

    /// Classify `error` as a domain error or a kernel anomaly.
    ///
    /// The default is [`FailureKind::Kernel`], and that default is the point: a
    /// backend that cannot classify its own error must never blame the user. A
    /// kernel refusal presented as user error hides a real regression and teaches
    /// users to distrust the tool, whereas a user error presented as a kernel bug
    /// is merely over-cautious. So a backend opts *in* to
    /// [`FailureKind::Invalid`] by downcasting the error it knows it produced and
    /// mapping only the cases where it rejected the input itself.
    ///
    /// This is additive on purpose: no operation signature changes, and a caller
    /// that only reads the `Display` message keeps working.
    fn classify(&self, error: &GeomError) -> FailureKind {
        FailureKind::Kernel {
            operation: "",
            message: error.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// Tangent chains
// ---------------------------------------------------------------------------

/// The edges tangent-continuous with `seed`, in the order the walk reaches them.
///
/// A fillet or chamfer applies to a whole smooth chain, not to the one segment the
/// user happened to click: the edges either side of a rounded corner are tangent, and
/// filleting only one leaves a visible step. The walk is over the kernel's own
/// topology — [`elements`](GeometryBackend::elements) for the candidate edges,
/// [`ancestors`](GeometryBackend::ancestors) for shared vertices, and
/// [`continuity`](GeometryBackend::continuity) for the join — so it works for any
/// backend that reports them.
///
/// Two edges are neighbours when they share a vertex. A neighbour joins the chain when
/// the join is smoother than [`Continuity::C0`] (`G1` or better; OCCT reports tangency
/// only). The seed is always first in the result, even when the backend cannot
/// enumerate it.
pub fn tangent_chain(
    backend: &dyn GeometryBackend,
    shape: &Shape,
    seed: &ElementRef,
) -> Vec<ElementRef> {
    let mut edges = backend.elements(shape, ElementKind::Edge);
    if !edges.iter().any(|edge| edge.name == seed.name) {
        edges.push(seed.clone());
    }

    // Vertex name → the edges that touch it. Names are the kernel's positional ones
    // (`Vertex3`), so they are the same for `elements` and `ancestors`.
    let mut by_vertex: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, edge) in edges.iter().enumerate() {
        for vertex in backend.ancestors(shape, edge, ElementKind::Vertex) {
            by_vertex.entry(vertex.name).or_default().push(index);
        }
    }

    let Some(seed_index) = edges.iter().position(|edge| edge.name == seed.name) else {
        return vec![seed.clone()];
    };

    let mut visited = vec![false; edges.len()];
    visited[seed_index] = true;
    let mut chain = vec![seed_index];
    let mut cursor = 0;
    while cursor < chain.len() {
        let current = chain[cursor];
        cursor += 1;

        let mut candidates = Vec::new();
        for vertex in backend.ancestors(shape, &edges[current], ElementKind::Vertex) {
            if let Some(indices) = by_vertex.get(&vertex.name) {
                candidates.extend(indices.iter().copied());
            }
        }
        candidates.sort_unstable();
        candidates.dedup();

        for candidate in candidates {
            if visited[candidate] {
                continue;
            }
            let smoother_than_sharp = matches!(
                backend.continuity(shape, &edges[current], &edges[candidate]),
                Some(Continuity::G1 | Continuity::C1 | Continuity::G2 | Continuity::C2)
            );
            if smoother_than_sharp {
                visited[candidate] = true;
                chain.push(candidate);
            }
        }
    }

    chain
        .into_iter()
        .map(|index| edges[index].clone())
        .collect()
}

// ---------------------------------------------------------------------------
// The null backend
// ---------------------------------------------------------------------------

/// A placeholder shape produced by [`NullBackend`]: enough to type-check and to
/// assert on in tests, with no kernel behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NullShape {
    pub kind: String,
}

/// A geometry kernel that produces placeholder shapes and **empty** [`History`].
///
/// It lets the document model, persistence and their tests run without OCCT: objects
/// still get a [`Shape`] to hold, but nothing is computed and no lineage is invented.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullBackend;

impl GeometryBackend for NullBackend {
    fn make_box(&self, _length: f64, _width: f64, _height: f64) -> Result<Shape, GeomError> {
        Ok(Shape::new(NullShape {
            kind: "box".to_string(),
        }))
    }

    fn make_edge(&self, curve: &EdgeCurve) -> Result<Shape, GeomError> {
        // The null backend invents no geometry, but it keeps the seam exercised.
        Ok(Shape::new(NullShape {
            kind: format!("edge:{}", curve.kind()),
        }))
    }

    fn fuse(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
        Ok(OpResult::new(
            Shape::new(NullShape {
                kind: "fuse".to_string(),
            }),
            History::default(),
        ))
    }

    fn cut(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
        Ok(OpResult::new(
            Shape::new(NullShape {
                kind: "cut".to_string(),
            }),
            History::default(),
        ))
    }

    fn fillet(
        &self,
        _shape: &Shape,
        _edges: &[ElementRef],
        _radius: f64,
    ) -> Result<OpResult, GeomError> {
        Ok(OpResult::new(
            Shape::new(NullShape {
                kind: "fillet".to_string(),
            }),
            History::default(),
        ))
    }

    fn place(&self, shape: &Shape, _placement: &Placement) -> Result<Shape, GeomError> {
        // The null backend has no geometry to move, so the handle is unchanged.
        Ok(shape.clone())
    }

    fn resolve(&self, _shape: &Shape, _name: &str) -> Option<Shape> {
        None
    }

    fn save_shape(&self, _shape: &Shape) -> Vec<u8> {
        Vec::new()
    }

    fn load_shape(&self, _bytes: &[u8]) -> Option<Shape> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_types::Rotation;

    #[test]
    fn a_rigid_move_carries_the_cached_tessellation_to_the_new_handle() {
        let cache = TessellationCache::new();
        let from = Shape::new(1u32);
        let to = Shape::new(2u32);
        cache
            .get_or_build(&from, 0.5, 0.5, || {
                Ok(Tessellation {
                    positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
                    normals: vec![[0.0, 0.0, 1.0], [0.0, 0.0, 1.0]],
                    ..Tessellation::default()
                })
            })
            .expect("a tessellation");

        assert!(cache.record_rigid(
            &from,
            &to,
            &Placement::new(Vector3::new(5.0, 0.0, 0.0), Rotation::identity())
        ));

        // The moved handle answers without meshing: a build closure that must not run.
        let base = cache
            .get_or_build(&to, 0.5, 0.5, || {
                panic!("the memo must answer for the moved handle")
            })
            .expect("the carried tessellation");
        assert_eq!(
            base.positions[0],
            [0.0, 0.0, 0.0],
            "the carried mesh stays in the frame it was built in"
        );
        assert_eq!(cache.delta(), Placement::new(Vector3::new(5.0, 0.0, 0.0), Rotation::identity()));

        let moved = cache.placed();
        assert_eq!(moved.positions[0], [5.0, 0.0, 0.0]);
        assert_eq!(moved.positions[1], [6.0, 0.0, 0.0]);
        assert_eq!(
            moved.normals[0],
            [0.0, 0.0, 1.0],
            "a translation keeps normals"
        );

        // The entry was re-keyed, so the old handle no longer matches it.
        assert!(!cache.record_rigid(&from, &to, &Placement::identity()));
    }

    #[test]
    fn a_rotation_keeps_the_normals_unit_length() {
        let cache = TessellationCache::new();
        let from = Shape::new(3u32);
        let to = Shape::new(4u32);
        cache
            .get_or_build(&from, 0.5, 0.5, || {
                Ok(Tessellation {
                    positions: vec![[1.0, 0.0, 0.0]],
                    normals: vec![[1.0, 0.0, 0.0]],
                    ..Tessellation::default()
                })
            })
            .expect("a tessellation");

        // A quarter turn about Z.
        let turn = Placement::new(
            Vector3::zero(),
            Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), std::f64::consts::FRAC_PI_2),
        );
        assert!(cache.record_rigid(&from, &to, &turn));

        let moved = cache.placed();
        assert!(
            (moved.positions[0][1] - 1.0).abs() < 1e-6,
            "a quarter turn about Z sends +X to +Y: {:?}",
            moved.positions[0]
        );
        let normal = moved.normals[0];
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        assert!(
            (length - 1.0).abs() < 1e-6,
            "normal {normal:?} is not unit length"
        );
    }

    #[test]
    fn null_backend_makes_placeholder_shapes() {
        let backend = NullBackend;
        let s = backend.make_box(1.0, 2.0, 3.0).unwrap();
        assert_eq!(
            s.downcast_ref::<NullShape>(),
            Some(&NullShape {
                kind: "box".to_string()
            })
        );
        assert!(s.kind().ends_with("NullShape"));
    }

    #[test]
    fn null_backend_reports_no_history() {
        let backend = NullBackend;
        let a = backend.make_box(1.0, 1.0, 1.0).unwrap();
        let b = backend.make_box(1.0, 1.0, 1.0).unwrap();
        let out = backend.fuse(&a, &b, 0.0).unwrap();
        assert!(out.history.is_empty());
        assert!(backend.resolve(&out.shape, "Face1").is_none());
    }

    #[test]
    fn shape_equality_is_handle_identity() {
        let a = Shape::new(1u32);
        let b = a.clone();
        let c = Shape::new(1u32);
        assert!(a.is_same(&b));
        assert_eq!(a, b);
        assert!(!a.is_same(&c));
        assert_ne!(a, c);
    }

    /// The memo must answer for the handle it was built from, and only that one.
    #[test]
    fn tessellation_cache_keys_on_handle_and_deflection() {
        let cache = TessellationCache::new();
        let shape = Shape::new(1u32);
        let build = || {
            Ok(Tessellation {
                positions: vec![[0.0, 0.0, 0.0]],
                ..Tessellation::default()
            })
        };

        let first = cache.get_or_build(&shape, 0.5, 0.5, build).unwrap();
        let again = cache.get_or_build(&shape, 0.5, 0.5, || panic!("a hit must not rebuild"));
        assert!(Arc::ptr_eq(&first, &again.unwrap()));

        // A different deflection, or a different handle, rebuilds.
        assert!(!Arc::ptr_eq(
            &first,
            &cache.get_or_build(&shape, 1.0, 0.5, build).unwrap()
        ));
        assert!(!Arc::ptr_eq(
            &first,
            &cache
                .get_or_build(&Shape::new(1u32), 0.5, 0.5, build)
                .unwrap()
        ));
    }

    #[test]
    fn element_map_roundtrips() {
        let mut map = ElementMap::new();
        assert!(map.is_empty());
        map.insert("Face1", Shape::new("face".to_string()));
        assert_eq!(map.len(), 1);
        assert!(map.get("Face1").is_some());
        assert!(map.get("Face2").is_none());
    }

    #[test]
    fn element_kinds_carry_their_freecad_prefixes() {
        assert_eq!(ElementKind::Face.prefix(), "Face");
        assert_eq!(ElementKind::Vertex.prefix(), "Vertex");
        assert_eq!(ElementKind::ALL.len(), 6);
    }

    #[test]
    fn capabilities_compose_and_test_membership() {
        let solid = Capabilities::BOOLEANS | Capabilities::FILLET;
        assert!(solid.contains(Capabilities::FILLET));
        assert!(!solid.contains(Capabilities::CHAMFER));
        assert!(Capabilities::all().contains(Capabilities::all()));
        assert!(Capabilities::empty().is_empty());
        assert!(solid.contains(Capabilities::empty()));
        assert!(!Capabilities::empty().contains(Capabilities::TESSELLATION));
    }

    #[test]
    fn element_map_folds_history() {
        let input = ElementRef {
            shape: Shape::new("in"),
            name: "Face1".to_string(),
        };
        let modified = ElementRef {
            shape: Shape::new("out-m"),
            name: "Face2".to_string(),
        };
        let generated = ElementRef {
            shape: Shape::new("out-g"),
            name: "Face3".to_string(),
        };
        let deleted = ElementRef {
            shape: Shape::new("gone"),
            name: "Face9".to_string(),
        };
        let mut history = History::default();
        history.modified.push((input.clone(), modified.clone()));
        history.generated.push((input, generated));
        history.deleted.push(deleted);

        let mut map = ElementMap::from_history(&history);
        let resolved = map.get("Face1").expect("the input name survives");
        assert!(resolved.is_same(&modified.shape), "the first output wins");
        assert!(map.get("Face9").is_none(), "a deleted element is absent");

        // A later rebuild that deletes the element removes the name.
        let deleted_now = History {
            deleted: vec![ElementRef {
                shape: Shape::new("gone"),
                name: "Face1".to_string(),
            }],
            ..History::default()
        };
        map.apply(&deleted_now);
        assert!(map.get("Face1").is_none(), "the name is retired");
    }

    #[test]
    fn null_backend_reports_no_topology() {
        let backend = NullBackend;
        let shape = backend.make_box(1.0, 1.0, 1.0).unwrap();
        let face = ElementRef {
            shape: shape.clone(),
            name: "Face1".to_string(),
        };

        assert!(backend.capabilities().is_empty());
        assert!(backend.elements(&shape, ElementKind::Face).is_empty());
        assert!(
            backend
                .ancestors(&shape, &face, ElementKind::Edge)
                .is_empty()
        );
        assert!(backend.continuity(&shape, &face, &face).is_none());
        assert!(
            backend
                .tessellate(&shape, &TessellationOptions::default())
                .is_err()
        );
        assert!(backend.chamfer(&shape, &[face], 1.0, None).is_err());
    }

    #[test]
    fn tessellation_reports_parts_and_primitives() {
        let mesh = Tessellation {
            positions: vec![[0.0_f32; 3]; 6],
            normals: Vec::new(),
            triangles: vec![0, 1, 2, 3, 4, 5],
            triangle_parts: vec![0, 1],
            edges: vec![0, 1, 2, 3, 4, 5],
            segment_parts: vec![0, 1, 0],
            vertices: vec![0, 2, 4],
            vertex_parts: vec![0, 0, 1],
            parts: vec!["Face1".to_string(), "Face2".to_string()],
        };

        assert!(!mesh.is_empty());
        assert_eq!(mesh.triangle_count(), 2);
        assert_eq!(mesh.segment_count(), 3);
        assert_eq!(mesh.part_id_of_triangle(1), Some(1));
        assert_eq!(mesh.part_id_of_segment(2), Some(0));
        assert_eq!(mesh.part_id_of_vertex(2), Some(1));
        assert_eq!(mesh.part_id_of_vertex(3), None);
        assert_eq!(mesh.part_name(1), Some("Face2"));
        assert_eq!(mesh.part_id("Face2"), Some(1));
        assert_eq!(mesh.part_id("Face3"), None);
        assert_eq!(mesh.part_id_of_triangle(2), None);
    }

    #[test]
    fn selection_refs_describe_whole_objects_and_elements() {
        let whole = SelectionRef::whole(7);
        assert_eq!(whole.object, 7);
        assert!(whole.is_whole());

        let face = SelectionRef::element(7, "Face6");
        assert_eq!(face.elements, vec!["Face6".to_string()]);
        assert!(!face.is_whole());
    }

    #[test]
    fn default_tessellation_options_are_scale_free() {
        let options = TessellationOptions::default();
        assert_eq!(options.linear_deflection, None);
        assert_eq!(options.angular_deflection, 0.5);
        assert!(!options.relative);
        assert_eq!(
            TessellationOptions::absolute(0.1).linear_deflection,
            Some(0.1)
        );
    }

    /// A tiny edge graph, so the tangent-chain walk is tested without a kernel:
    /// `Edge1` and `Edge2` meet at `Vertex1` tangentially, `Edge2` and `Edge3` meet at
    /// `Vertex2` sharply.
    struct GraphBackend;

    fn edge(name: &str) -> ElementRef {
        ElementRef {
            shape: Shape::new(NullShape {
                kind: name.to_string(),
            }),
            name: name.to_string(),
        }
    }

    impl GeometryBackend for GraphBackend {
        fn make_box(&self, _l: f64, _w: f64, _h: f64) -> Result<Shape, GeomError> {
            Err(unsupported("make box"))
        }

        fn fuse(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
            Err(unsupported("fuse"))
        }

        fn cut(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
            Err(unsupported("cut"))
        }

        fn fillet(
            &self,
            _shape: &Shape,
            _edges: &[ElementRef],
            _radius: f64,
        ) -> Result<OpResult, GeomError> {
            Err(unsupported("fillet"))
        }

        fn place(&self, _shape: &Shape, _placement: &Placement) -> Result<Shape, GeomError> {
            Err(unsupported("place"))
        }

        fn resolve(&self, _shape: &Shape, _name: &str) -> Option<Shape> {
            None
        }

        fn save_shape(&self, _shape: &Shape) -> Vec<u8> {
            Vec::new()
        }

        fn load_shape(&self, _bytes: &[u8]) -> Option<Shape> {
            None
        }

        fn elements(&self, _shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
            if kind == ElementKind::Edge {
                vec![edge("Edge1"), edge("Edge2"), edge("Edge3")]
            } else {
                Vec::new()
            }
        }

        fn ancestors(
            &self,
            _shape: &Shape,
            element: &ElementRef,
            kind: ElementKind,
        ) -> Vec<ElementRef> {
            if kind != ElementKind::Vertex {
                return Vec::new();
            }
            let vertices: &[&str] = match element.name.as_str() {
                "Edge1" => &["Vertex1"],
                "Edge2" => &["Vertex1", "Vertex2"],
                "Edge3" => &["Vertex2"],
                _ => &[],
            };
            vertices.iter().map(|name| edge(name)).collect()
        }

        fn continuity(&self, _shape: &Shape, a: &ElementRef, b: &ElementRef) -> Option<Continuity> {
            match (a.name.as_str(), b.name.as_str()) {
                ("Edge1", "Edge2") | ("Edge2", "Edge1") => Some(Continuity::G1),
                ("Edge2", "Edge3") | ("Edge3", "Edge2") => Some(Continuity::C0),
                _ => None,
            }
        }
    }

    fn graph_shape() -> Shape {
        Shape::new(NullShape {
            kind: "graph".to_string(),
        })
    }

    #[test]
    fn a_tangent_chain_follows_smooth_neighbours_only() {
        let shape = graph_shape();
        let chain = tangent_chain(&GraphBackend, &shape, &edge("Edge1"));
        assert_eq!(
            chain.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["Edge1", "Edge2"],
            "the sharp Edge3 does not join the chain"
        );

        // Starting mid-chain reaches the smooth side and stops at the sharp one.
        let chain = tangent_chain(&GraphBackend, &shape, &edge("Edge2"));
        assert_eq!(
            chain.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["Edge2", "Edge1"]
        );
    }

    #[test]
    fn a_tangent_chain_of_an_isolated_edge_is_just_that_edge() {
        let shape = graph_shape();
        let seed = edge("Edge3");
        let names = |chain: Vec<ElementRef>| {
            chain
                .iter()
                .map(|edge| edge.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(tangent_chain(&GraphBackend, &shape, &seed)),
            ["Edge3"]
        );

        // A backend that reports no topology still returns the seed.
        assert_eq!(names(tangent_chain(&NullBackend, &shape, &seed)), ["Edge3"]);
    }

    #[test]
    fn the_default_classification_never_blames_the_user() {
        // Neither dummy backend overrides `classify`, so this is the trait's
        // default: an error the backend cannot classify is reportable, not the
        // user's fault.
        let unsupported: GeomError = Box::new(UnsupportedOperation("fillet"));
        let foreign: GeomError = Box::new(std::io::Error::other("not from a kernel"));

        for backend in [&NullBackend as &dyn GeometryBackend, &GraphBackend] {
            for error in [&unsupported, &foreign] {
                assert_eq!(
                    backend.classify(error),
                    FailureKind::Kernel {
                        operation: "",
                        message: error.to_string(),
                    }
                );
            }
        }
    }

    #[test]
    fn the_failure_kinds_describe_themselves() {
        let invalid = FailureKind::Invalid {
            reason: InvalidReason::NonPositiveValue,
            message: "invalid input: fillet radius must be positive and finite".to_string(),
        };
        assert!(invalid.to_string().contains("a size is out of range"));
        assert!(invalid.to_string().contains("fillet radius"));

        let kernel = FailureKind::Kernel {
            operation: "fillet",
            message: "OCCT raised".to_string(),
        };
        assert_eq!(kernel.to_string(), "fillet: OCCT raised");

        let anonymous = FailureKind::Kernel {
            operation: "",
            message: "OCCT raised".to_string(),
        };
        assert_eq!(anonymous.to_string(), "OCCT raised");

        // `Other` keeps the backend's own text as its description.
        assert_eq!(InvalidReason::Other("boundary wire".to_string()).to_string(), "boundary wire");
    }
}
