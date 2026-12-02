//! # FerroCAD Part workbench (`ferrocad_part`)
//!
//! The first module built on the document-object SPI. It registers two things with
//! `ferrocad_core`:
//!
//! - **`Part::Feature`** — an object type with a `Shape` and a `Placement`, via
//!   [`ferrocad_core::object_registry::ObjectType`];
//! - **`Part::DatumPlane`** — a persistent selectable plane: its `Shape` (one
//!   planar face named `Face1`) is derived from `Placement` + `Size` on recompute;
//! - **`Part::DatumLine`** / **`Part::DatumPoint`** / **`Part::LocalCoordinateSystem`**
//!   — attachment-driven datums carrying the attach property set;
//! - **`Part::Offset`** / **`Part::Offset2D`** / **`Part::Thickness`** / **`Part::Loft`**
//!   — link-driven wrappers over the `makeOffset`, `makeOffset2D`,
//!   `makeThickness` and `makeLoft` verbs;
//! - **`Part::Fillet`** / **`Part::Chamfer`** — parametric dress-up features whose
//!   `execute` resolves their selected edge names through the base shape's lineage
//!   first and the backend's positional names second, expands them to tangent chains,
//!   and writes the rebuilt shape to their output `Shape`;
//! - **`Part::PropertyPartShape`** — a property *value* type holding a
//!   [`ferrocad_geom::Shape`], via [`ferrocad_core::extension`];
//! - **`Part::PropertyTopoShapeList`** — the list counterpart, holding an ordered
//!   `Vec<Shape>` (upstream `PropertyTopoShapeList`).
//!
//! Part depends **only on the seam** ([`ferrocad_geom`]), never on a concrete kernel:
//! the application composes it with one — `ferrocad_part::register(Arc::new(OcctBackend::new()))`.
//! That is what lets the kernel be replaced (or swapped per edition) without touching
//! Part, and keeps `ferrocad_core` geometry-agnostic. See `docs/developer/architecture/occt-integration.md`.
//!
//! # Building
//!
//! The library needs no kernel. Its tests use OCCT through a dev-dependency, so they
//! still need OCCT 7.8+; the crate is **not** a default member.

pub mod attach;
mod containers;
mod datum;
mod datum_types;
mod derived_types;
mod dress;
mod dress_up;
mod edge;
mod extrusion;
mod extra_types;
pub mod feature_python;
pub mod geometry;
pub mod schema;
mod booleans;
mod constructors;
mod curves;
mod elements;
mod evaluate;
mod faces;
mod geomops;
mod massprops;
mod handles;
mod io_types;
mod offset_types;
mod partdesign;
mod placement;
mod polygon;
mod primitives;
mod reads;
mod simple_primitives;
mod shapes;
mod solids;
mod surface;
mod transforms;
mod shape_property;

use std::any::Any;
use std::fmt;
use std::sync::{Arc, OnceLock};

use ferrocad_core::object_registry::{self, BodyMembership, ObjectType};
use ferrocad_core::{
    Document, ExtensionData, ExtensionValue, ObjectId, Property, Quantity, Unit, prop_status,
};
use ferrocad_core::property_types;

use ferrocad_geom::{GeometryBackend, Shape};
use ferrocad_types::{Placement, Vector3};

pub use datum::DATUM_PLANE_TYPE;
pub use dress_up::{CHAMFER_TYPE, FILLET_TYPE};
pub use extrusion::EXTRUSION_TYPE;
pub use partdesign::{DRAFT_TYPE, PLANE_TYPE};

/// A millimetre length as the property a Part feature stores.
///
/// Upstream FreeCAD stores these as `App::PropertyLength`, so this is a
/// `Property::Quantity`: the property pane shows the unit, and a document saved by
/// FreeCAD recomputes through [`float_property`] instead of falling back to a default
/// because the value was a `Quantity` rather than a bare float.
pub(crate) fn length(value: f64) -> Property {
    Property::Quantity(Quantity::new(value, Unit::Millimeter))
}
pub use containers::{
    COMMON_TYPE, COMPOUND_TYPE, CUT_TYPE, FUSE_TYPE, MULTICOMMON_TYPE, MULTIFUSE_TYPE,
};
pub use shape_property::{
    make_shape_property, resolve_element_in, shape_of, ResolveElementError, ShapeProperty, TYPE_NAME,
};

/// The registered type name of the shape-list property.
pub const SHAPE_LIST_TYPE_NAME: &str = "Part::PropertyTopoShapeList";

/// The deflection every display sync tessellates at, in model units.
///
/// One number, because the memo behind it holds **one** entry per shape: a display
/// hook that meshed at a different deflection from the host would evict the other's
/// entry and re-mesh the body on every alternation. `Shape.mesh`'s default is the
/// upstream one (`0.5`); a host that meshes the document itself uses this instead,
/// and `Part.DISPLAY_DEFLECTION` publishes it to the scripts so a display hook can
/// pass it explicitly (see `python/ferrocad_parametric`).
pub const DISPLAY_DEFLECTION: f64 = 0.2;

/// A list of kernel shapes, held as a [`Property::Extension`] (upstream
/// `Part::PropertyTopoShapeList`).
///
/// The entries use the same per-shape encoding as [`ShapeProperty`] — the injected
/// backend's in-memory bytes (BREP with OCCT) — framed with a little-endian `u64`
/// count and a `u64` byte length per entry, so the list boundaries survive the trip
/// through the document JSON.
///
/// Limitation: the seam's [`Shape`] cannot represent a null shape, so a null
/// `Part.Shape()` cannot be stored as a list entry (upstream keeps it as a null
/// `TopoShape`); the Python converter rejects such an assignment rather than
/// silently dropping or shifting entries.
pub struct ShapeListProperty {
    shapes: Vec<Shape>,
}

impl ShapeListProperty {
    /// An empty list — the default value.
    pub fn empty() -> Self {
        ShapeListProperty { shapes: Vec::new() }
    }

    /// A property holding `shapes`, in order.
    pub fn new(shapes: Vec<Shape>) -> Self {
        ShapeListProperty { shapes }
    }

    /// A copy of the held shapes (shape handles are cheap to clone).
    pub fn shapes(&self) -> Vec<Shape> {
        self.shapes.clone()
    }

    /// Replace the held shapes.
    pub fn set_shapes(&mut self, shapes: Vec<Shape>) {
        self.shapes = shapes;
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.shapes.len()
    }

    /// Whether the list holds no shapes.
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }
}

impl ExtensionData for ShapeListProperty {
    fn type_name(&self) -> &str {
        SHAPE_LIST_TYPE_NAME
    }

    fn clone_box(&self) -> Box<dyn ExtensionData> {
        Box::new(ShapeListProperty {
            shapes: self.shapes.clone(),
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn eq(&self, other: &dyn ExtensionData) -> bool {
        let Some(other) = other.as_any().downcast_ref::<ShapeListProperty>() else {
            return false;
        };
        self.shapes.len() == other.shapes.len()
            && self
                .shapes
                .iter()
                .zip(&other.shapes)
                .all(|(a, b)| a.is_same(b))
    }

    fn save(&self) -> Vec<u8> {
        let backend = crate::backend();
        let mut out = Vec::new();
        out.extend_from_slice(&(self.shapes.len() as u64).to_le_bytes());
        for shape in &self.shapes {
            let blob = backend.save_shape(shape);
            out.extend_from_slice(&(blob.len() as u64).to_le_bytes());
            out.extend_from_slice(&blob);
        }
        out
    }

    /// Upstream `Part::PropertyTopoShapeList` writes one member per entry
    /// (`PartShapeN.0.brp`, `PartShapeN.1.brp`, …), so core does not have to
    /// understand the length-framed `save()` blob.
    fn fcstd_members(&self) -> Option<Vec<(String, Vec<u8>)>> {
        let backend = crate::backend();
        Some(
            self.shapes
                .iter()
                .enumerate()
                .map(|(index, shape)| (index.to_string(), backend.save_shape(shape)))
                .collect(),
        )
    }

    fn debug(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ShapeListProperty({} shapes)", self.shapes.len())
    }
}

/// Wrap a [`ShapeListProperty`] as a `Property::Extension` value.
pub fn make_shape_list_property(property: ShapeListProperty) -> Property {
    Property::Extension(ExtensionValue::new(Box::new(property)))
}

/// Borrow the [`ShapeListProperty`] inside `property`, if it is one.
pub fn shape_list_of(property: &Property) -> Option<&ShapeListProperty> {
    match property {
        Property::Extension(value) => value.data().as_any().downcast_ref::<ShapeListProperty>(),
        _ => None,
    }
}

/// Register `Part::PropertyTopoShapeList`. Idempotent.
fn register_shape_list() {
    property_types::register_extension(
        SHAPE_LIST_TYPE_NAME,
        || make_shape_list_property(ShapeListProperty::empty()),
        restore_shape_list,
    );
}

/// One little-endian `u64` off the front of `rest`.
fn take_u64(rest: &mut &[u8]) -> Option<u64> {
    if rest.len() < 8 {
        return None;
    }
    let (head, tail) = rest.split_at(8);
    *rest = tail;
    let mut word = [0u8; 8];
    word.copy_from_slice(head);
    Some(u64::from_le_bytes(word))
}

fn restore_shape_list(bytes: &[u8]) -> Option<Box<dyn ExtensionData>> {
    if bytes.is_empty() {
        return Some(Box::new(ShapeListProperty::empty()));
    }
    let backend = crate::backend();
    let mut rest = bytes;
    let count = usize::try_from(take_u64(&mut rest)?).ok()?;
    // Each entry needs at least its length prefix; reject a corrupt count before
    // reserving for it.
    if count > rest.len() / 8 {
        return None;
    }
    let mut shapes = Vec::with_capacity(count);
    for _ in 0..count {
        let len = usize::try_from(take_u64(&mut rest)?).ok()?;
        if len > rest.len() {
            return None;
        }
        let (blob, tail) = rest.split_at(len);
        rest = tail;
        shapes.push(backend.load_shape(blob)?);
    }
    if !rest.is_empty() {
        return None;
    }
    Some(Box::new(ShapeListProperty::new(shapes)))
}

/// The analytic half of Part (lines, segments, circles, arcs, ellipses, wires).
///
/// A consumer of `ferrocad_part` gets **both** halves from one crate — these
/// curves and [`ferrocad_geom::Shape`] — exactly as `import Part` does upstream.
/// The leaf itself is [`ferrocad_curves`]; this is a deliberate re-export, not a
/// second dependency edge from Part to the kernel.
pub use ferrocad_curves;

/// The kernel the Part workbench was composed with.
static BACKEND: OnceLock<Arc<dyn GeometryBackend>> = OnceLock::new();

/// The injected geometry backend.
///
/// # Panics
/// If [`register`] has not been called.
pub fn backend() -> Arc<dyn GeometryBackend> {
    Arc::clone(
        BACKEND
            .get()
            .expect("ferrocad_part::register was not called"),
    )
}

/// The injected geometry backend, or `None` when this host has no kernel.
///
/// The doorway uses this so a host that linked no kernel gets a refusal from
/// `Part.call` rather than a panic.
pub fn registered_backend() -> Option<Arc<dyn GeometryBackend>> {
    BACKEND.get().map(Arc::clone)
}

/// The shape a parked handle id names, for a host that holds a value rather than a verb.
///
/// A shared `Part.Shape` (`python/_part_shared.py`) keeps the doorway handle
/// (`{"$": "shape", "id": N}`), so a native entry point that takes a `Part.Shape` can
/// accept that object by resolving the id here. `None` for an id that parks something
/// else, or nothing at all.
pub fn shape_of_handle(id: u64) -> Option<ferrocad_geom::Shape> {
    geometry::shape_by_id(id).ok()
}

/// Drop a handle by id.
///
/// The script-facing `release` verb and a host's `Part._release` (called from the shared
/// `Shape.__del__`) both land here, so the placement record and the registry entry go
/// together.
pub fn release_handle(id: u64) -> bool {
    geometry::release_by_id(id)
}

/// The shape a parked handle names, with the display memo the property shares.
///
/// A host that receives a shared `Part.Shape` (`python/_part_shared.py`) resolves its
/// handle with this. The cache is the property's own `Arc`, so a display sync that
/// follows `obj.Shape` hits the same memo instead of re-meshing: the handle, the
/// property and the wrapper share one cache, which is what keeps a large document's
/// display cost at a copy rather than a `BRepMesh` pass.
pub fn shape_and_cache_of_handle(
    id: u64,
) -> Option<(ferrocad_geom::Shape, std::sync::Arc<ferrocad_geom::TessellationCache>)> {
    ferrocad_doc_api::handles::with(id, |value| {
        let property = value
            .data()
            .as_any()
            .downcast_ref::<ShapeProperty>()?;
        Some((property.shape()?, property.tessellation_cache()))
    })?
}

/// The placement the geometry verbs recorded beside a handle, or the identity.
///
/// A handle's geometry is already baked at this placement, so a host converting the
/// handle back to a property stores the pair verbatim (as `shape_to_py` does for a
/// document property). Absent means no verb placed it and the identity applies.
pub fn placement_of_handle(id: u64) -> ferrocad_types::Placement {
    geometry::placement_of(id)
}

/// Compose Part with a geometry backend and register its types. Idempotent; an
/// application calls this once at startup with the kernel it wants.
pub fn register(backend: Arc<dyn GeometryBackend>) {
    let _ = BACKEND.set(backend);
    // The geometry verbs are the `"part"` namespace of the script doorway. Registering
    // them here means a host that composes Part gets them whichever binding it embeds,
    // and the doorway itself never names this crate.
    ferrocad_doc_api::namespace::register("part", Arc::new(geometry::Geometry));
    shape_property::register();
    register_shape_list();
    object_registry::register("Part::Feature", Arc::new(Feature));
    object_registry::register(DATUM_PLANE_TYPE, Arc::new(datum::DatumPlane));
    datum_types::register();
    partdesign::register();
    object_registry::register(BOX_TYPE, Arc::new(BoxPrimitive));
    object_registry::register(CYLINDER_TYPE, Arc::new(CylinderPrimitive));
    object_registry::register(SPHERE_TYPE, Arc::new(SpherePrimitive));
    object_registry::register(CONE_TYPE, Arc::new(ConePrimitive));
    object_registry::register(REGULAR_POLYGON_TYPE, Arc::new(RegularPolygonPrimitive));
    simple_primitives::register();
    derived_types::register();
    offset_types::register();
    io_types::register();
    extra_types::register();
    object_registry::register(
        FUSE_TYPE,
        Arc::new(containers::Boolean {
            kind: containers::BooleanKind::Fuse,
        }),
    );
    object_registry::register(
        CUT_TYPE,
        Arc::new(containers::Boolean {
            kind: containers::BooleanKind::Cut,
        }),
    );
    object_registry::register(
        COMMON_TYPE,
        Arc::new(containers::Boolean {
            kind: containers::BooleanKind::Common,
        }),
    );
    object_registry::register(
        MULTIFUSE_TYPE,
        Arc::new(containers::Multi {
            kind: containers::BooleanKind::Fuse,
        }),
    );
    object_registry::register(
        MULTICOMMON_TYPE,
        Arc::new(containers::Multi {
            kind: containers::BooleanKind::Common,
        }),
    );
    object_registry::register(COMPOUND_TYPE, Arc::new(containers::Compound));
    object_registry::register(FILLET_TYPE, Arc::new(dress_up::Fillet));
    object_registry::register(CHAMFER_TYPE, Arc::new(dress_up::Chamfer));
    // What push/pull creates. Kernel-neutral, so the browser and a
    // `--script-host=plain` desktop can build one too.
    extrusion::register();
}

/// A convenience box from the injected backend (what a script's `Part.makeBox` calls).
pub fn make_box(length: f64, width: f64, height: f64) -> Option<Shape> {
    backend().make_box(length, width, height).ok()
}

/// `Part::Box`: a parametric box (`Length` × `Width` × `Height`).
///
/// The shape is rebuilt by `execute` (a document recompute), so the object behaves
/// like upstream's `Part::Box`: set the dimensions, recompute, read `Shape`.
pub const BOX_TYPE: &str = "Part::Box";

struct BoxPrimitive;

/// Read a float property, or the default when it is absent/another kind.
fn float_property(doc: &Document, id: ObjectId, name: &str, default: f64) -> f64 {
    doc.object(id)
        .and_then(|object| object.properties.get(name))
        .and_then(|value| match value {
            Property::Float(value) => Some(*value),
            Property::Integer(value) => Some(*value as f64),
            Property::Quantity(value) => Some(value.value_mm()),
            _ => None,
        })
        .unwrap_or(default)
}

impl ObjectType for BoxPrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            ("Length".to_string(), length(10.0), prop_status::NONE),
            ("Width".to_string(), length(10.0), prop_status::NONE),
            ("Height".to_string(), length(10.0), prop_status::NONE),
            (
                "Placement".to_string(),
                Property::Placement(Placement::identity()),
                prop_status::NONE,
            ),
            (
                "Shape".to_string(),
                make_shape_property(ShapeProperty::empty()),
                prop_status::NONE,
            ),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Box".to_string(), format!("Part box {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (length, width, height, placement) = {
            let Some(object) = doc.object(id) else {
                return;
            };
            let placement = match object.properties.get("Placement") {
                Some(Property::Placement(placement)) => Some(*placement),
                _ => None,
            };
            (
                float_property(doc, id, "Length", 10.0),
                float_property(doc, id, "Width", 10.0),
                float_property(doc, id, "Height", 10.0),
                placement,
            )
        };

        if !(length > 0.0 && width > 0.0 && height > 0.0) {
            doc.mark_invalid(id);
            return;
        }

        let shape = match backend().make_box(length, width, height) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        let shape = match placement {
            Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
            None => shape,
        };
        doc.set_property_raw(id, "Shape", make_shape_property(ShapeProperty::new(shape)));
    }
}

/// `Part::Cylinder`: `Radius` × `Height`, growing along the placement's Z axis.
pub const CYLINDER_TYPE: &str = "Part::Cylinder";

struct CylinderPrimitive;

impl ObjectType for CylinderPrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            ("Radius".to_string(), length(2.0), prop_status::NONE),
            ("Height".to_string(), length(10.0), prop_status::NONE),
            ("Angle".to_string(), Property::Float(360.0), prop_status::NONE),
            (
                "Placement".to_string(),
                Property::Placement(Placement::identity()),
                prop_status::NONE,
            ),
            (
                "Shape".to_string(),
                make_shape_property(ShapeProperty::empty()),
                prop_status::NONE,
            ),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Cylinder".to_string(), format!("Part cylinder {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (radius, height, angle, placement) = {
            let Some(object) = doc.object(id) else {
                return;
            };
            let placement = match object.properties.get("Placement") {
                Some(Property::Placement(placement)) => Some(*placement),
                _ => None,
            };
            (
                float_property(doc, id, "Radius", 2.0),
                float_property(doc, id, "Height", 10.0),
                float_property(doc, id, "Angle", 360.0),
                placement,
            )
        };

        // The bound OCCT constructor only makes a full cylinder.
        if !(radius > 0.0 && height > 0.0) || (angle - 360.0).abs() > 1e-9 {
            doc.mark_invalid(id);
            return;
        }

        let shape = match backend().make_cylinder(
            radius,
            height,
            Vector3::zero(),
            Vector3::new(0.0, 0.0, 1.0),
        ) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        let shape = match placement {
            Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
            None => shape,
        };
        doc.set_property_raw(id, "Shape", make_shape_property(ShapeProperty::new(shape)));
    }
}

/// `Part::Sphere`: a sphere of `Radius` centred on the placement's base.
pub const SPHERE_TYPE: &str = "Part::Sphere";

struct SpherePrimitive;

impl ObjectType for SpherePrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            ("Radius".to_string(), length(5.0), prop_status::NONE),
            (
                "Angle1".to_string(),
                Property::Float(-90.0),
                prop_status::NONE,
            ),
            (
                "Angle2".to_string(),
                Property::Float(90.0),
                prop_status::NONE,
            ),
            (
                "Angle3".to_string(),
                Property::Float(360.0),
                prop_status::NONE,
            ),
            (
                "Placement".to_string(),
                Property::Placement(Placement::identity()),
                prop_status::NONE,
            ),
            (
                "Shape".to_string(),
                make_shape_property(ShapeProperty::empty()),
                prop_status::NONE,
            ),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Sphere".to_string(), format!("Part sphere {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (radius, angle1, angle2, angle3, placement) = {
            let Some(object) = doc.object(id) else {
                return;
            };
            let placement = match object.properties.get("Placement") {
                Some(Property::Placement(placement)) => Some(*placement),
                _ => None,
            };
            (
                float_property(doc, id, "Radius", 5.0),
                float_property(doc, id, "Angle1", -90.0),
                float_property(doc, id, "Angle2", 90.0),
                float_property(doc, id, "Angle3", 360.0),
                placement,
            )
        };

        // The bound OCCT constructor only makes a full sphere.
        if !(radius > 0.0)
            || (angle1 + 90.0).abs() > 1e-9
            || (angle2 - 90.0).abs() > 1e-9
            || (angle3 - 360.0).abs() > 1e-9
        {
            doc.mark_invalid(id);
            return;
        }

        let shape = match backend().make_sphere(radius, Vector3::zero()) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        let shape = match placement {
            Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
            None => shape,
        };
        doc.set_property_raw(id, "Shape", make_shape_property(ShapeProperty::new(shape)));
    }
}

/// `Part::Cone`: `Radius1` at the base, `Radius2` at `Height`, along the placement's Z axis.
pub const CONE_TYPE: &str = "Part::Cone";

struct ConePrimitive;

impl ObjectType for ConePrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            ("Radius1".to_string(), length(2.0), prop_status::NONE),
            ("Radius2".to_string(), length(4.0), prop_status::NONE),
            ("Height".to_string(), length(10.0), prop_status::NONE),
            (
                "Angle".to_string(),
                Property::Float(360.0),
                prop_status::NONE,
            ),
            (
                "Placement".to_string(),
                Property::Placement(Placement::identity()),
                prop_status::NONE,
            ),
            (
                "Shape".to_string(),
                make_shape_property(ShapeProperty::empty()),
                prop_status::NONE,
            ),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Cone".to_string(), format!("Part cone {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (radius1, radius2, height, angle, placement) = {
            let Some(object) = doc.object(id) else {
                return;
            };
            let placement = match object.properties.get("Placement") {
                Some(Property::Placement(placement)) => Some(*placement),
                _ => None,
            };
            (
                float_property(doc, id, "Radius1", 2.0),
                float_property(doc, id, "Radius2", 4.0),
                float_property(doc, id, "Height", 10.0),
                float_property(doc, id, "Angle", 360.0),
                placement,
            )
        };

        // The bound OCCT constructor only makes a full cone.
        if !(height > 0.0) || (angle - 360.0).abs() > 1e-9 {
            doc.mark_invalid(id);
            return;
        }

        let shape = match backend().make_cone(
            radius1,
            radius2,
            height,
            Vector3::zero(),
            Vector3::new(0.0, 0.0, 1.0),
        ) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        let shape = match placement {
            Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
            None => shape,
        };
        doc.set_property_raw(id, "Shape", make_shape_property(ShapeProperty::new(shape)));
    }
}

/// `Part::RegularPolygon`: a closed wire of `Polygon` edges at `Circumradius`.
///
/// As upstream, the first vertex lies on the placement's X axis and the wire
/// stays on the placement's XY plane.
pub const REGULAR_POLYGON_TYPE: &str = "Part::RegularPolygon";

struct RegularPolygonPrimitive;

/// Read an integer property, or the default when it is absent/another kind.
fn integer_property(doc: &Document, id: ObjectId, name: &str, default: i64) -> i64 {
    doc.object(id)
        .and_then(|object| object.properties.get(name))
        .and_then(|value| match value {
            Property::Integer(value) => Some(*value),
            Property::Float(value) => Some(*value as i64),
            _ => None,
        })
        .unwrap_or(default)
}

impl ObjectType for RegularPolygonPrimitive {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            (
                "Polygon".to_string(),
                Property::Integer(6),
                prop_status::NONE,
            ),
            ("Circumradius".to_string(), length(2.0), prop_status::NONE),
            (
                "Placement".to_string(),
                Property::Placement(Placement::identity()),
                prop_status::NONE,
            ),
            (
                "Shape".to_string(),
                make_shape_property(ShapeProperty::empty()),
                prop_status::NONE,
            ),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some((
            "RegularPolygon".to_string(),
            format!("Part regular polygon {name}"),
        ))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        let (sides, circumradius, placement) = {
            let Some(object) = doc.object(id) else {
                return;
            };
            let placement = match object.properties.get("Placement") {
                Some(Property::Placement(placement)) => Some(*placement),
                _ => None,
            };
            (
                integer_property(doc, id, "Polygon", 6),
                float_property(doc, id, "Circumradius", 2.0),
                placement,
            )
        };

        if sides < 3 || !(circumradius > 0.0) {
            doc.mark_invalid(id);
            return;
        }

        let step = std::f64::consts::TAU / sides as f64;
        let points = (0..sides)
            .map(|index| {
                let angle = step * index as f64;
                Vector3::new(circumradius * angle.cos(), circumradius * angle.sin(), 0.0)
            })
            .collect::<Vec<_>>();
        let curves = match ferrocad_curves::polygon(&points, true) {
            Ok(curves) => curves,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };

        let mut edges = Vec::with_capacity(curves.len());
        for curve in &curves {
            match backend().make_edge(curve) {
                Ok(edge) => edges.push(edge),
                Err(_) => {
                    doc.mark_invalid(id);
                    return;
                }
            }
        }
        let shape = match backend().make_wire(&edges) {
            Ok(shape) => shape,
            Err(_) => {
                doc.mark_invalid(id);
                return;
            }
        };
        let shape = match placement {
            Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
            None => shape,
        };
        doc.set_property_raw(id, "Shape", make_shape_property(ShapeProperty::new(shape)));
    }
}

/// Move a `Part::Feature`'s stored geometry so `obj.Shape` follows `obj.Placement`.
///
/// Upstream `Part::Feature::onChanged`: a placement write moves the body. The geometry
/// is always stored placed (`shape == placement · base`), so the re-bake is a rigid move
/// by `placement · stored⁻¹`; the display memo is carried onto the new handle (see
/// [`ferrocad_geom::TessellationCache::record_rigid`]) instead of being thrown away. The
/// write goes through [`Document::set_property_derived`], so it lands in the same
/// transaction as the placement write and an undo restores both halves.
///
/// It lives here, not in a Python binding, so every host applies one rule: the CPython
/// desktop and the RustPython browser both reach it through
/// [`sync_shape_and_placement`]. Every path that registers a Part feature composes a
/// backend first, so the move always has a kernel to run it.
pub fn sync_placement(doc: &mut Document, id: ObjectId) {
    let Some(Property::Placement(placement)) = doc
        .object(id)
        .and_then(|object| object.properties.get("Placement"))
        .cloned()
    else {
        return;
    };
    let Some(property) = doc
        .object(id)
        .and_then(|object| object.properties.get("Shape"))
        .and_then(shape_of)
    else {
        return;
    };
    let Some(shape) = property.shape() else {
        return;
    };
    let stored = property.placement();
    if stored == placement {
        return;
    }
    let memo = property.tessellation_cache();
    let delta = placement.compose(&stored.inverse());
    let Ok(moved) = backend().moved(&shape, &delta) else {
        return;
    };
    memo.record_rigid(&shape, &moved, &delta);
    let property = ShapeProperty::with_placement_and_memo(moved, placement, memo);
    doc.set_property_derived(id, "Shape", make_shape_property(property));
}

/// Keep a Part feature's `Shape` and `Placement` in step (upstream `Feature::onChanged`).
///
/// This is the one implementation every host and every Part feature type calls: each
/// object type's `on_property_changed` passes the name it saw and whether the type is a
/// Python feature. `Part::Feature` uses `false`; `Part::FeaturePython` and
/// `Part::Part2DObjectPython` use `true`, because their proxy assigns *local* geometry
/// during a recompute and the object keeps its placement, baking it into that geometry.
///
/// A `Placement` write is the same rigid re-bake for both kinds (see
/// [`sync_placement`]). A `Shape` write follows upstream's rules:
///
/// - a shape that carries its own accumulated placement (an operation result, or a
///   preplaced `Part.Shape`) hands that placement to the object;
/// - otherwise a plain feature adopts the shape's (identity) transform, so an object
///   whose `Placement` was rotated ends up at the identity with world-space geometry,
///   exactly as upstream does for a script assignment outside a recompute;
/// - a Python feature keeps its placement and bakes it into the freshly assigned local
///   geometry, which is what makes a Draft wire's `obj.Shape.Vertexes` come back in
///   global coordinates.
///
/// Every write goes through [`Document::set_property_derived`], so the mirror lands in
/// the same transaction: undoing a move puts the geometry back, and aborting a failed
/// operation leaves neither half moved. Re-baking replaces every sub-shape handle, so the
/// stored lineage is dropped (positional element names still resolve).
pub fn sync_shape_and_placement(
    doc: &mut Document,
    id: ObjectId,
    name: &str,
    keep_placement: bool,
) {
    match name {
        "Placement" => sync_placement(doc, id),
        "Shape" => adopt_assigned_shape(doc, id, keep_placement),
        _ => {}
    }
}

/// The `Shape` half of [`sync_shape_and_placement`].
fn adopt_assigned_shape(doc: &mut Document, id: ObjectId, keep_placement: bool) {
    let (shape, stored) = {
        let Some(property) = doc
            .object(id)
            .and_then(|object| object.properties.get("Shape"))
            .and_then(shape_of)
        else {
            return;
        };
        let Some(shape) = property.shape() else {
            return;
        };
        (shape, property.placement())
    };
    let object_placement = doc
        .object(id)
        .and_then(|object| match object.properties.get("Placement") {
            Some(Property::Placement(placement)) => Some(*placement),
            _ => None,
        })
        .unwrap_or_else(Placement::identity);
    if stored != Placement::identity() {
        // The assigned shape carries its own placement: adopt it.
        if stored != object_placement {
            doc.set_property_derived(id, "Placement", Property::Placement(stored));
        }
        return;
    }
    if !keep_placement {
        // A plain feature: the shape is world-space geometry. Adopt its (identity)
        // transform, as upstream's non-recomputing rule does.
        if object_placement != Placement::identity() {
            doc.set_property_derived(
                id,
                "Placement",
                Property::Placement(Placement::identity()),
            );
        }
        return;
    }
    if object_placement == Placement::identity() {
        return;
    }
    // A local shape on a Python feature that already has a placement: bake the placement
    // into the geometry, keeping the object where it is.
    let Ok(moved) = backend().transform(&shape, &object_placement.to_matrix()) else {
        return;
    };
    let property = ShapeProperty::with_placement(moved, object_placement);
    doc.set_property_derived(id, "Shape", make_shape_property(property));
}

/// `Part::Feature`: a shape plus a placement.
struct Feature;

impl ObjectType for Feature {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        vec![
            (
                "Shape".to_string(),
                make_shape_property(ShapeProperty::empty()),
                prop_status::NONE,
            ),
            (
                "Placement".to_string(),
                Property::Placement(Placement::identity()),
                prop_status::NONE,
            ),
        ]
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Base".to_string(), format!("Part feature {name}")))
    }

    /// Keep the body with its placement on every host, not only the one that links the
    /// CPython wrapper. See [`sync_shape_and_placement`].
    fn on_property_changed(&self, doc: &mut Document, id: ObjectId, name: &str) {
        sync_shape_and_placement(doc, id, name, false);
    }

    /// A plain Part shape (or a Python-driven one) is a body's **base**: at most
    /// one, and only while the body has no feature (upstream
    /// `Body::isAllowed`'s `Part::Feature` branch).
    fn body_membership(&self) -> BodyMembership {
        BodyMembership::Base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::{property_types, Document};
    use ferrocad_occt::OcctBackend;

    /// Compose Part with OCCT (as an application would).
    fn setup() {
        register(Arc::new(OcctBackend::new()));
    }

    #[test]
    fn registers_the_property_and_object_types() {
        setup();
        assert!(property_types::contains("Part::PropertyPartShape"));
        assert!(object_registry::is_registered("Part::Feature"));
        assert!(object_registry::is_registered(BOX_TYPE));
    }

    #[test]
    fn a_part_box_executes_into_a_box_shape() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Box", BOX_TYPE);

        // The primitive exposes the properties upstream's Part::Box has.
        let object = doc.object(id).unwrap();
        assert_eq!(
            object.properties.get("Length"),
            Some(&length(10.0))
        );
        assert!(object.properties.get("Width").is_some());
        assert!(object.properties.get("Height").is_some());
        assert!(
            shape_of(object.properties.get("Shape").unwrap())
                .unwrap()
                .shape()
                .is_none(),
            "the shape is empty until the first recompute"
        );

        doc.set_property(id, "Length", Property::Float(3.0)).unwrap();
        doc.recompute().unwrap();
        let object = doc.object(id).unwrap();
        let shape = shape_of(object.properties.get("Shape").unwrap())
            .unwrap()
            .shape()
            .expect("a recompute builds the box");
        assert!(backend().resolve(&shape, "Face6").is_some(), "a box has six faces");
    }

    #[test]
    fn a_non_positive_box_is_marked_invalid() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("BadBox", BOX_TYPE);
        doc.set_property(id, "Height", Property::Float(0.0)).unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_boolean_and_a_compound_carry_a_placement() {
        setup();
        let mut doc = Document::new();
        for type_id in [
            containers::FUSE_TYPE,
            containers::CUT_TYPE,
            containers::COMMON_TYPE,
            containers::MULTIFUSE_TYPE,
            containers::MULTICOMMON_TYPE,
            containers::COMPOUND_TYPE,
        ] {
            let id = doc.add_object(type_id, type_id);
            let placement = doc.object(id).unwrap().properties.get("Placement");
            assert!(
                matches!(placement, Some(Property::Placement(_))),
                "{type_id} has no Placement, so the shell cannot anchor or move it"
            );
        }
    }

    /// Two overlapping 10 mm boxes, recomputed and ready to link.
    fn two_boxes(doc: &mut Document) {
        two_boxes_at(doc, 5.0, 0.0);
    }

    /// Two 10 mm boxes, the second offset by `(x, y)`, recomputed and ready to link.
    fn two_boxes_at(doc: &mut Document, x: f64, y: f64) {
        for name in ["BoxA", "BoxB"] {
            let id = doc.add_object(name, BOX_TYPE);
            doc.set_property(id, "Length", Property::Float(10.0)).unwrap();
            doc.set_property(id, "Width", Property::Float(10.0)).unwrap();
            doc.set_property(id, "Height", Property::Float(10.0)).unwrap();
            let placement = if name == "BoxB" {
                Placement {
                    base: ferrocad_types::Vector3::new(x, y, 0.0),
                    rotation: ferrocad_types::Rotation::identity(),
                }
            } else {
                Placement::identity()
            };
            doc.set_property(id, "Placement", Property::Placement(placement))
                .unwrap();
        }
        doc.recompute().unwrap();
    }

    fn stored_shape(doc: &Document, id: ObjectId) -> Shape {
        shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
            .unwrap()
            .shape()
            .expect("the feature produced a shape")
    }

    #[test]
    fn a_part_cylinder_executes_into_a_cylinder() {
        setup();
        let direct = backend()
            .make_cylinder(2.0, 10.0, Vector3::zero(), Vector3::new(0.0, 0.0, 1.0))
            .expect("the seam builds a cylinder");
        assert!(backend().mass_properties(&direct).unwrap().volume > 0.0);
        let mut doc = Document::new();
        let id = doc.add_object("Cylinder", CYLINDER_TYPE);
        doc.set_property(id, "Radius", Property::Float(2.0)).unwrap();
        doc.recompute().unwrap();
        let shape = stored_shape(&doc, id);
        let mass = backend()
            .mass_properties(&shape)
            .expect("a cylinder has mass properties");
        assert!((mass.volume - std::f64::consts::PI * 4.0 * 10.0).abs() < 1e-6);
    }

    #[test]
    fn a_part_sphere_executes_into_a_sphere() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Sphere", SPHERE_TYPE);
        doc.set_property(id, "Radius", Property::Float(5.0)).unwrap();
        doc.recompute().unwrap();
        let object = doc.object(id).unwrap();
        assert!(!object.invalid);
        let shape = stored_shape(&doc, id);
        let mass = backend()
            .mass_properties(&shape)
            .expect("a sphere has mass properties");
        let expected = 4.0 / 3.0 * std::f64::consts::PI * 125.0;
        assert!((mass.volume - expected).abs() < 1e-6);
    }

    #[test]
    fn a_part_cone_executes_into_a_cone() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Cone", CONE_TYPE);
        doc.set_property(id, "Radius1", Property::Float(2.0)).unwrap();
        doc.set_property(id, "Radius2", Property::Float(1.0)).unwrap();
        doc.set_property(id, "Height", Property::Float(3.0)).unwrap();
        doc.recompute().unwrap();
        let object = doc.object(id).unwrap();
        assert!(!object.invalid);
        let shape = stored_shape(&doc, id);
        let mass = backend()
            .mass_properties(&shape)
            .expect("a cone has mass properties");
        let expected = std::f64::consts::PI * 3.0 / 3.0 * (4.0 + 2.0 + 1.0);
        assert!((mass.volume - expected).abs() < 1e-6);
    }

    #[test]
    fn a_regular_polygon_executes_into_a_wire() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Triangle", REGULAR_POLYGON_TYPE);
        doc.set_property(id, "Polygon", Property::Integer(3))
            .unwrap();
        doc.set_property(id, "Circumradius", Property::Float(1.0))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert_eq!(
            backend()
                .elements(&shape, ferrocad_geom::ElementKind::Edge)
                .len(),
            3
        );
    }

    #[test]
    fn a_regular_polygon_rebuilds_when_the_side_count_changes() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("Polygon", REGULAR_POLYGON_TYPE);
        doc.set_property(id, "Circumradius", Property::Float(1.0))
            .unwrap();
        doc.recompute().unwrap();
        doc.set_property(id, "Polygon", Property::Integer(8))
            .unwrap();
        doc.recompute().unwrap();
        let shape = stored_shape(&doc, id);
        assert_eq!(
            backend()
                .elements(&shape, ferrocad_geom::ElementKind::Edge)
                .len(),
            8
        );
    }

    #[test]
    fn booleans_execute_from_linked_boxes() {
        setup();
        let mut doc = Document::new();
        two_boxes(&mut doc);

        for (type_id, name) in [(FUSE_TYPE, "Fuse"), (CUT_TYPE, "Cut"), (COMMON_TYPE, "Common")] {
            let id = doc.add_object(name, type_id);
            doc.set_property(id, "Base", Property::Link("BoxA".into()))
                .unwrap();
            doc.set_property(id, "Tool", Property::Link("BoxB".into()))
                .unwrap();
            doc.recompute().unwrap();
            let shape = stored_shape(&doc, id);
            assert!(
                backend().resolve(&shape, "Face1").is_some(),
                "{name} produced a shape"
            );
            assert!(!doc.object(id).unwrap().invalid, "{name} is valid");
        }
    }

    #[test]
    fn multi_booleans_fold_their_linked_boxes() {
        setup();
        let mut doc = Document::new();
        two_boxes(&mut doc);

        for (type_id, name) in [(MULTIFUSE_TYPE, "MultiFuse"), (MULTICOMMON_TYPE, "MultiCommon")] {
            let id = doc.add_object(name, type_id);
            doc.set_property(
                id,
                "Shapes",
                Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
            )
            .unwrap();
            doc.recompute().unwrap();
            let shape = stored_shape(&doc, id);
            assert!(
                backend().resolve(&shape, "Face1").is_some(),
                "{name} produced a shape"
            );
            assert!(!doc.object(id).unwrap().invalid, "{name} is valid");
            if type_id == MULTIFUSE_TYPE {
                assert!(
                    !stored_property(&doc, id).lineage().map().is_empty(),
                    "{name} folds its operation histories into one lineage"
                );
            }
        }
    }

    /// Two 10 mm boxes face to face along X make one 10 × 10 × 20 solid, but the
    /// kernel keeps the seam: ten faces. `Refine` — upstream's default — unifies the
    /// coplanar pairs and leaves the six of a box.
    #[test]
    fn refine_unifies_the_seam_a_boolean_leaves() {
        setup();
        let mut doc = Document::new();
        two_boxes_at(&mut doc, 10.0, 0.0);

        let id = boolean(&mut doc, "Fuse", FUSE_TYPE);
        let refined = stored_shape(&doc, id);
        assert_eq!(
            backend()
                .elements(&refined, ferrocad_geom::ElementKind::Face)
                .len(),
            6,
            "Refine is on by default, so the seam is unified"
        );
        assert!(
            !stored_property(&doc, id).lineage().map().is_empty(),
            "the refine keeps the boolean's lineage"
        );
        assert!(
            backend().resolve(&refined, "Face1").is_some(),
            "a name recorded by the refine still resolves"
        );

        doc.set_property(id, "Refine", Property::Bool(false)).unwrap();
        doc.recompute().unwrap();
        let raw = stored_shape(&doc, id);
        assert_eq!(
            backend()
                .elements(&raw, ferrocad_geom::ElementKind::Face)
                .len(),
            10,
            "Refine off keeps the seam the fuse created"
        );
    }

    /// A `Part::Compound` of two overlapping boxes: the common of the children is
    /// the 5 × 10 × 10 overlap, while the compound itself has no shared volume.
    fn compound_of_two_overlapping_boxes(doc: &mut Document) -> ObjectId {
        two_boxes(doc);
        let id = doc.add_object("Compound", COMPOUND_TYPE);
        doc.set_property(
            id,
            "Links",
            Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        id
    }

    fn volume(shape: &Shape) -> f64 {
        backend()
            .mass_properties(shape)
            .expect("OCCT measures the shape")
            .volume
    }

    #[test]
    fn a_lone_compound_multi_common_flattens_to_its_children() {
        setup();
        let mut doc = Document::new();
        let compound = compound_of_two_overlapping_boxes(&mut doc);

        let id = doc.add_object("Common", MULTICOMMON_TYPE);
        doc.set_property(id, "Shapes", Property::LinkList(vec!["Compound".into()]))
            .unwrap();
        doc.recompute().unwrap();
        let object = doc.object(id).unwrap();
        assert!(!object.invalid, "a lone compound is a valid multi-common");
        assert_eq!(
            object.properties.get("Behavior"),
            Some(&Property::Enumeration(
                vec![
                    "CommonOfAllShapes".to_string(),
                    "CommonOfFirstAndRest".to_string()
                ],
                0
            )),
            "Behavior defaults to CommonOfAllShapes"
        );
        let shape = stored_shape(&doc, id);
        assert!(
            (volume(&shape) - 500.0).abs() < 1e-6,
            "CommonOfAllShapes intersects the compound's children: {}",
            volume(&shape)
        );
        assert!(
            backend().count_sub_shapes(&stored_shape(&doc, compound), "Solid").unwrap() == 2,
            "the compound is untouched"
        );

        // `CommonOfFirstAndRest` takes the compound as one shape, so nothing is
        // flattened: the common of one shape is that shape.
        doc.set_property(
            id,
            "Behavior",
            Property::Enumeration(
                vec![
                    "CommonOfAllShapes".to_string(),
                    "CommonOfFirstAndRest".to_string(),
                ],
                1,
            ),
        )
        .unwrap();
        doc.recompute().unwrap();
        assert!(
            (volume(&stored_shape(&doc, id)) - 2000.0).abs() < 1e-6,
            "CommonOfFirstAndRest keeps the compound whole"
        );
    }

    #[test]
    fn a_lone_compound_multi_fuse_flattens_to_its_children() {
        setup();
        let mut doc = Document::new();
        compound_of_two_overlapping_boxes(&mut doc);

        let id = doc.add_object("Fuse", MULTIFUSE_TYPE);
        doc.set_property(id, "Shapes", Property::LinkList(vec!["Compound".into()]))
            .unwrap();
        doc.recompute().unwrap();
        assert!(!doc.object(id).unwrap().invalid, "the fuse of the children runs");
        let shape = stored_shape(&doc, id);
        assert!(
            (volume(&shape) - 1500.0).abs() < 1e-6,
            "the union of the children is 2 × 1000 − the 500 overlap: {}",
            volume(&shape)
        );
    }

    #[test]
    fn a_multi_fuse_needs_two_shapes() {
        setup();
        let mut doc = Document::new();
        two_boxes(&mut doc);

        let id = doc.add_object("Fuse", MULTIFUSE_TYPE);
        doc.set_property(id, "Shapes", Property::LinkList(vec!["BoxA".into()]))
            .unwrap();
        let _ = doc.recompute();
        assert!(
            doc.object(id).unwrap().invalid,
            "upstream refuses fewer than two shapes"
        );
    }

    #[test]
    fn a_compound_contains_its_linked_shapes() {
        setup();
        let mut doc = Document::new();
        two_boxes(&mut doc);

        let id = doc.add_object("Compound", COMPOUND_TYPE);
        doc.set_property(
            id,
            "Links",
            Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
        )
        .unwrap();
        doc.recompute().unwrap();
        let shape = stored_shape(&doc, id);
        assert_eq!(
            backend()
                .elements(&shape, ferrocad_geom::ElementKind::Solid)
                .len(),
            2
        );
    }

    #[test]
    fn a_boolean_without_tools_is_invalid() {
        setup();
        let mut doc = Document::new();
        two_boxes(&mut doc);
        let id = doc.add_object("Lonely", FUSE_TYPE);
        doc.set_property(id, "Base", Property::Link("BoxA".into()))
            .unwrap();
        let _ = doc.recompute();
        assert!(doc.object(id).unwrap().invalid);
    }

    #[test]
    fn a_part_feature_gets_shape_and_placement() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("box", "Part::Feature");
        let object = doc.object(id).unwrap();
        assert!(object.properties.get("Shape").is_some());
        assert_eq!(
            object.properties.get("Placement"),
            Some(&Property::Placement(Placement::identity()))
        );
    }

    #[test]
    fn a_shape_round_trips_through_the_property() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("box", "Part::Feature");

        let shape = make_box(10.0, 10.0, 10.0).unwrap();
        doc.set_property(id, "Shape", make_shape_property(ShapeProperty::new(shape)))
            .unwrap();

        let stored = doc.object(id).unwrap().properties.get("Shape").unwrap();
        let recovered = shape_of(stored).unwrap().shape().unwrap();
        assert!(backend().resolve(&recovered, "Face1").is_some());
    }

    #[test]
    fn writing_a_placement_moves_a_part_features_shape() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("box", "Part::Feature");
        let shape = make_box(10.0, 10.0, 10.0).unwrap();
        doc.set_property(id, "Shape", make_shape_property(ShapeProperty::new(shape)))
            .unwrap();

        let before = backend().bounds(&stored_shape(&doc, id)).expect("bounds");
        let moved = Placement::new(
            Vector3::new(5.0, 0.0, 0.0),
            ferrocad_types::Rotation::identity(),
        );
        doc.set_property(id, "Placement", Property::Placement(moved))
            .unwrap();
        let after = backend().bounds(&stored_shape(&doc, id)).expect("bounds");

        assert!(
            (after.0.x - before.0.x - 5.0).abs() < 1e-9,
            "the placement write moved the geometry: {before:?} -> {after:?}"
        );
        // The re-bake keeps the datum the placement names, so `Shape.Placement` reports
        // the write and a later move composes from it rather than from the origin.
        assert_eq!(stored_property(&doc, id).placement(), moved);
    }

    fn object_placement(doc: &Document, id: ObjectId) -> Placement {
        match doc
            .object(id)
            .and_then(|object| object.properties.get("Placement"))
        {
            Some(Property::Placement(placement)) => *placement,
            _ => Placement::identity(),
        }
    }

    #[test]
    fn assigning_a_world_shape_resets_a_moved_features_placement() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("box", "Part::Feature");
        let moved = Placement::new(
            Vector3::new(5.0, 0.0, 0.0),
            ferrocad_types::Rotation::identity(),
        );
        doc.set_property(id, "Placement", Property::Placement(moved))
            .unwrap();

        // A local (identity-placed) shape is world-space geometry, so the object adopts
        // its transform and the datum goes back to the origin.
        doc.set_property(
            id,
            "Shape",
            make_shape_property(ShapeProperty::new(make_box(10.0, 10.0, 10.0).unwrap())),
        )
        .unwrap();
        assert_eq!(object_placement(&doc, id), Placement::identity());
    }

    #[test]
    fn assigning_a_placed_shape_adopts_its_placement() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("box", "Part::Feature");
        let placement = Placement::new(
            Vector3::new(3.0, 0.0, 0.0),
            ferrocad_types::Rotation::identity(),
        );
        let placed = backend()
            .place(&make_box(10.0, 10.0, 10.0).unwrap(), &placement)
            .unwrap();

        doc.set_property(
            id,
            "Shape",
            make_shape_property(ShapeProperty::with_placement(placed, placement)),
        )
        .unwrap();
        assert_eq!(object_placement(&doc, id), placement);
    }

    #[test]
    fn a_python_feature_bakes_its_placement_into_an_assigned_local_shape() {
        setup();
        let mut doc = Document::new();
        let id = doc.add_object("proxy", "Part::Feature");
        let placement = Placement::new(
            Vector3::new(2.0, 0.0, 0.0),
            ferrocad_types::Rotation::identity(),
        );
        doc.set_property(id, "Placement", Property::Placement(placement))
            .unwrap();
        // A proxy assigns local geometry during a recompute. Write it raw so the plain
        // feature rule does not reset the placement first, then run the Python-feature
        // half the object type calls.
        doc.set_property_raw(
            id,
            "Shape",
            make_shape_property(ShapeProperty::new(make_box(2.0, 3.0, 4.0).unwrap())),
        );
        sync_shape_and_placement(&mut doc, id, "Shape", true);

        assert_eq!(stored_property(&doc, id).placement(), placement);
        let bounds = backend().bounds(&stored_shape(&doc, id)).expect("bounds");
        assert!(
            (bounds.0.x - 2.0).abs() < 1e-9,
            "the placement is baked into the geometry: {bounds:?}"
        );
    }

    #[test]
    fn a_shape_persists_through_json() {
        setup();
        let shape = make_box(10.0, 10.0, 10.0).unwrap();
        let value = make_shape_property(ShapeProperty::new(shape));

        let json = serde_json::to_string(&value).unwrap();
        let back: Property = serde_json::from_str(&json).unwrap();
        let recovered = shape_of(&back).unwrap().shape().unwrap();
        assert!(backend().resolve(&recovered, "Face6").is_some());
    }

    #[test]
    fn an_empty_shape_property_round_trips() {
        setup();
        let value = make_shape_property(ShapeProperty::empty());
        let json = serde_json::to_string(&value).unwrap();
        let back: Property = serde_json::from_str(&json).unwrap();
        assert!(shape_of(&back).unwrap().shape().is_none());
    }

    /// The `ShapeProperty` stored under `id`'s `Shape`.
    fn stored_property(doc: &Document, id: ObjectId) -> &ShapeProperty {
        shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
            .expect("the Shape property is a ShapeProperty")
    }

    /// Whether `name` is a backend positional name (`Face6`, `Edge12`, `Vertex3`, …).
    fn is_positional_name(name: &str) -> bool {
        ["Solid", "Shell", "Face", "Wire", "Edge", "Vertex"]
            .iter()
            .any(|prefix| {
                name.strip_prefix(prefix)
                    .and_then(|ordinal| ordinal.parse::<usize>().ok())
                    .is_some_and(|ordinal| ordinal >= 1)
            })
    }

    fn boolean(doc: &mut Document, name: &str, type_id: &str) -> ObjectId {
        let id = doc.add_object(name, type_id);
        doc.set_property(id, "Base", Property::Link("BoxA".into()))
            .unwrap();
        doc.set_property(id, "Tool", Property::Link("BoxB".into()))
            .unwrap();
        doc.recompute().unwrap();
        id
    }

    #[test]
    fn booleans_store_a_positional_lineage() {
        setup();
        let mut doc = Document::new();
        // Corner overlap: the cut keeps more output names than the tool deletes, so
        // both maps survive the fold's retire-by-name pass.
        two_boxes_at(&mut doc, 5.0, 5.0);

        for (type_id, name) in [(FUSE_TYPE, "Fuse"), (CUT_TYPE, "Cut")] {
            let id = boolean(&mut doc, name, type_id);
            let property = stored_property(&doc, id);
            let lineage = property.lineage();

            assert!(
                !lineage.map().is_empty(),
                "{name} kept a non-empty forward map"
            );
            assert!(
                !lineage.reverse().is_empty(),
                "{name} kept a non-empty reverse map"
            );
            assert_eq!(lineage.version(), &ferrocad_geom::MapVersion::default());

            let mut faces = 0;
            for (element, _) in lineage.map().iter() {
                assert!(
                    is_positional_name(element),
                    "{name} forward key {element:?} is a positional name"
                );
                if element.starts_with("Face") {
                    faces += 1;
                }
            }
            assert!(faces > 0, "{name} names faces");

            for (output, inputs) in lineage.reverse().iter() {
                assert!(
                    is_positional_name(output),
                    "{name} reverse key {output:?} is a positional name"
                );
                assert!(!inputs.is_empty(), "{name} {output} has a producer");
                for input in inputs {
                    assert!(
                        is_positional_name(input),
                        "{name} producer {input:?} is a positional name"
                    );
                }
            }
        }
    }

    #[test]
    fn a_boolean_lineage_survives_a_json_round_trip() {
        setup();
        let mut doc = Document::new();
        two_boxes_at(&mut doc, 5.0, 5.0);
        let id = boolean(&mut doc, "Fuse", FUSE_TYPE);

        let original = stored_property(&doc, id).lineage().clone();
        assert!(!original.map().is_empty());
        assert!(!original.reverse().is_empty());

        let value = doc
            .object(id)
            .unwrap()
            .properties
            .get("Shape")
            .unwrap()
            .clone();
        let json = serde_json::to_string(&value).unwrap();
        let back: Property = serde_json::from_str(&json).unwrap();
        let restored = shape_of(&back).unwrap();
        assert!(restored.shape().is_some(), "the shape survives");

        let lineage = restored.lineage();
        assert_eq!(lineage.version(), original.version());
        assert_eq!(lineage.map().len(), original.map().len());
        assert_eq!(
            lineage
                .map()
                .iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            original
                .map()
                .iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            "the forward names round-trip"
        );
        assert_eq!(
            lineage
                .reverse()
                .iter()
                .map(|(output, inputs)| (output, inputs.to_vec()))
                .collect::<Vec<_>>(),
            original
                .reverse()
                .iter()
                .map(|(output, inputs)| (output, inputs.to_vec()))
                .collect::<Vec<_>>(),
            "the reverse relations round-trip"
        );
        assert!(
            lineage
                .map()
                .iter()
                .any(|(name, _)| name.starts_with("Face")),
            "the restored map still names faces"
        );
    }

    #[test]
    fn legacy_raw_brep_still_restores() {
        setup();
        let shape = make_box(10.0, 10.0, 10.0).unwrap();
        let raw = backend().save_shape(&shape);
        assert!(!raw.is_empty());
        assert!(!raw.starts_with(b"FCSHPROP"), "raw BREP is not enveloped");

        let restored =
            property_types::restore_extension(TYPE_NAME, &raw).expect("legacy raw BREP loads");
        let property = restored
            .as_any()
            .downcast_ref::<ShapeProperty>()
            .expect("restores a ShapeProperty");
        assert!(
            property.lineage().map().is_empty(),
            "legacy bytes carry no lineage"
        );
        assert!(property.lineage().reverse().is_empty());
        let shape = property.shape().expect("the legacy shape");
        assert!(backend().resolve(&shape, "Face6").is_some());
    }

    #[test]
    fn an_empty_history_leaves_the_lineage_empty() {
        setup();
        let mut doc = Document::new();
        two_boxes(&mut doc);

        let id = doc.add_object("Compound", COMPOUND_TYPE);
        doc.set_property(
            id,
            "Links",
            Property::LinkList(vec!["BoxA".into(), "BoxB".into()]),
        )
        .unwrap();
        doc.recompute().unwrap();

        let property = stored_property(&doc, id);
        assert!(property.lineage().map().is_empty());
        assert!(property.lineage().reverse().is_empty());
    }
}
