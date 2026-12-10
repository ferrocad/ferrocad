//! `Mesh::PropertyMeshKernel` and `Mesh::Feature`.
//!
//! The property value is a [`Mesh`] behind [`Property::Extension`], with a small
//! hand-written binary envelope for persistence. The object type adds the two
//! properties FreeCAD's `Mesh::Feature` has: `Mesh` (this property) and `Placement`.
//!
//! # Persisted form
//!
//! ```text
//! "FCMESHPROP" | version:u16
//!              | point-count:u64  (x:f64, y:f64, z:f64)*
//!              | facet-count:u64  (a:u32, b:u32, c:u32)*
//!              | base(x,y,z:f64) | quaternion(w,x,y,z:f64)
//! ```
//!
//! Lengths are little-endian. The version is [`ENVELOPE_VERSION`] (1); an
//! unrecognised version is rejected rather than guessed at. The placement's
//! quaternion is stored without the cached `raw_axis`, matching
//! `Rotation`'s equality rule.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use ferrocad_core::object_registry::{self, BodyMembership, ObjectType};
use ferrocad_core::property_types;
use ferrocad_core::{
    Document, ExtensionData, ExtensionValue, FcstdKind, ObjectId, Placement, Property, Rotation,
    Vector3, prop_status,
};

use crate::mesh::Mesh;

/// The registered property type name (`Mesh::PropertyMeshKernel`, upstream's
/// `Mesh::PropertyMeshKernel`).
pub const TYPE_NAME: &str = "Mesh::PropertyMeshKernel";

/// The registered object type name (`Mesh::Feature`).
pub const FEATURE_TYPE: &str = "Mesh::Feature";

/// The registered Python-feature object type (`Mesh::FeaturePython`).
pub const FEATURE_PYTHON_TYPE: &str = "Mesh::FeaturePython";

/// The envelope magic. A raw mesh file has no such prefix, so the forms cannot be
/// confused.
const MAGIC: &[u8; 10] = b"FCMESHPROP";

/// The envelope layout version.
const ENVELOPE_VERSION: u16 = 1;

/// A mesh-valued property (`Mesh::PropertyMeshKernel`).
#[derive(Debug, Clone, PartialEq)]
pub struct MeshProperty {
    mesh: Mesh,
}

impl MeshProperty {
    /// An empty mesh — the default value.
    pub fn empty() -> Self {
        MeshProperty {
            mesh: Mesh::empty(),
        }
    }

    /// A property holding `mesh`.
    pub fn new(mesh: Mesh) -> Self {
        MeshProperty { mesh }
    }

    /// The held mesh.
    pub fn mesh(&self) -> &Mesh {
        &self.mesh
    }

    /// The held mesh, mutably.
    pub fn mesh_mut(&mut self) -> &mut Mesh {
        &mut self.mesh
    }

    /// Replace the held mesh.
    pub fn set_mesh(&mut self, mesh: Mesh) {
        self.mesh = mesh;
    }

    /// Consume the property and return its mesh.
    pub fn into_mesh(self) -> Mesh {
        self.mesh
    }
}

impl ExtensionData for MeshProperty {
    fn type_name(&self) -> &str {
        TYPE_NAME
    }

    fn tag(&self) -> Option<&'static str> {
        Some("mesh")
    }

    fn clone_box(&self) -> Box<dyn ExtensionData> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn eq(&self, other: &dyn ExtensionData) -> bool {
        other
            .as_any()
            .downcast_ref::<MeshProperty>()
            .is_some_and(|other| other.mesh == self.mesh)
    }

    fn save(&self) -> Vec<u8> {
        let capacity = MAGIC.len()
            + 2
            + 8
            + self.mesh.count_points() * 24
            + 8
            + self.mesh.count_facets() * 12
            + 3 * 8
            + 4 * 8;
        let mut out = Vec::with_capacity(capacity);
        out.extend_from_slice(MAGIC);
        put_u16(&mut out, ENVELOPE_VERSION);

        put_u64(&mut out, self.mesh.count_points() as u64);
        for point in self.mesh.points() {
            put_f64(&mut out, point.x);
            put_f64(&mut out, point.y);
            put_f64(&mut out, point.z);
        }

        put_u64(&mut out, self.mesh.count_facets() as u64);
        for facet in self.mesh.facets() {
            for &index in facet {
                put_u32(&mut out, index);
            }
        }

        let placement = self.mesh.placement();
        put_f64(&mut out, placement.base.x);
        put_f64(&mut out, placement.base.y);
        put_f64(&mut out, placement.base.z);
        for component in placement.rotation.q {
            put_f64(&mut out, component);
        }
        out
    }

    /// `.FCStd` stores the mesh in its own `MeshKernelN.bms` member, exactly as
    /// upstream's `PropertyMeshKernel::Save` does (`<Mesh file="MeshKernel.bms"/>`).
    ///
    /// The bytes come from [`Mesh::write_bms_bytes`](Mesh::write_bms_bytes), so the
    /// save needs no temp file. The mesh placement also rides in the BMS info
    /// field; the object's `Placement` property stays authoritative, and for a
    /// FerroCAD-written document the two are kept in sync.
    fn fcstd_members(&self) -> Option<Vec<(String, Vec<u8>)>> {
        let bytes = self.mesh.write_bms_bytes().ok()?;
        Some(vec![(String::new(), bytes)])
    }

    fn fcstd_kind(&self) -> FcstdKind {
        FcstdKind::new("MeshKernel", "Mesh", "bms")
    }

    fn debug(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MeshProperty({} points, {} facets)",
            self.mesh.count_points(),
            self.mesh.count_facets()
        )
    }
}

/// Wrap a [`MeshProperty`] as a `Property::Extension` value.
pub fn make_mesh_property(property: MeshProperty) -> Property {
    Property::Extension(ExtensionValue::new(Box::new(property)))
}

/// Borrow the [`MeshProperty`] inside `property`, if it is one.
pub fn mesh_of(property: &Property) -> Option<&MeshProperty> {
    match property {
        Property::Extension(value) => value.data().as_any().downcast_ref::<MeshProperty>(),
        _ => None,
    }
}

/// Register `Mesh::PropertyMeshKernel`, `Mesh::Feature` and
/// `Mesh::FeaturePython`. Idempotent through [`crate::register`].
pub(crate) fn register() {
    property_types::register_extension(
        TYPE_NAME,
        || make_mesh_property(MeshProperty::empty()),
        restore,
    );
    object_registry::register(FEATURE_TYPE, Arc::new(Feature));
    object_registry::register(FEATURE_PYTHON_TYPE, Arc::new(FeaturePython));
}

/// `Mesh` + `Placement`, shared by `Mesh::Feature` and `Mesh::FeaturePython`.
///
/// `output` marks the mesh as the feature's computed result: a Python proxy writes
/// it during `execute`, and an output write must not re-enforce the object.
fn feature_properties(output: bool) -> Vec<(String, Property, u32)> {
    let mesh_status = if output {
        prop_status::OUTPUT
    } else {
        prop_status::NONE
    };
    vec![
        (
            "Mesh".to_string(),
            make_mesh_property(MeshProperty::empty()),
            mesh_status,
        ),
        (
            "Placement".to_string(),
            Property::Placement(Placement::identity()),
            prop_status::NONE,
        ),
    ]
}

/// `Mesh::Feature`.
struct Feature;

impl ObjectType for Feature {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        feature_properties(false)
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Base".to_string(), format!("Mesh feature {name}")))
    }

    fn on_property_changed(&self, doc: &mut Document, id: ObjectId, name: &str) {
        mirror_placement_and_mesh(doc, id, name);
    }
}

/// `Mesh::FeaturePython`: a `Mesh::Feature` whose rebuild is a Python proxy.
///
/// Upstream this is `Mesh::Feature` plus the `App::FeaturePython` extension
/// (`Mesh::FeatureMeshPython.cpp`), so it owns the same `Mesh`/`Placement` pair
/// and the same mirror. `execute` only records a request: core is
/// interpreter-free, and the binding runs `proxy.execute(obj)` once the document
/// lock is released (the Part feature types work the same way).
struct FeaturePython;

impl ObjectType for FeaturePython {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        feature_properties(true)
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("Base".to_string(), format!("Mesh feature {name}")))
    }

    fn on_property_changed(&self, doc: &mut Document, id: ObjectId, name: &str) {
        mirror_placement_and_mesh(doc, id, name);
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if !object_registry::python_executor_available() {
            doc.mark_invalid_with(
                id,
                "no Python interpreter is available to run the feature's proxy",
            );
            return;
        }
        doc.mark_python_pending(id);
    }

    fn is_python_feature(&self) -> bool {
        true
    }

    /// A Python-driven mesh **supports** a body without being its solid.
    ///
    /// Upstream's `Body::isAllowed` refuses every mesh (its allow-list is a C++
    /// class test), which would keep a subdivision cage out of a body entirely.
    /// A cage is the reference geometry a body's base feature is built from, so
    /// it takes the `Support` role: any number may join, it never becomes the
    /// `Tip`, and it does not stop a `Part::Feature`/`PartDesign` solid from
    /// becoming the `BaseFeature`/`Tip`.
    fn body_membership(&self) -> BodyMembership {
        BodyMembership::Support
    }
}

/// Keep `Placement` and the mesh transform in sync, upstream
/// `MeshFeature::onChanged`.
///
/// - `Placement` assignment mirrors the object transform into the mesh, so
///   `obj.Mesh.Topology` and `obj.Mesh.BoundBox` follow it **without** a recompute.
/// - `Mesh` assignment adopts the new mesh's transform into `Placement`.
///
/// Both writes use [`Document::set_property_derived`], which records the mirror
/// in the same transaction but neither re-runs this hook nor touches the object,
/// so the pair cannot recurse and an undo of either half restores both.
/// Undo/redo re-runs this hook from [`Document`]'s restore path with the same
/// result.
fn mirror_placement_and_mesh(doc: &mut Document, id: ObjectId, name: &str) {
    match name {
        "Placement" => {
            let Some(Property::Placement(placement)) = doc
                .object(id)
                .and_then(|object| object.properties.get("Placement"))
                .cloned()
            else {
                return;
            };
            let Some(mut property) = doc
                .object(id)
                .and_then(|object| object.properties.get("Mesh"))
                .and_then(mesh_of)
                .cloned()
            else {
                return;
            };
            property.mesh_mut().set_placement(placement);
            doc.set_property_derived(id, "Mesh", make_mesh_property(property));
        }
        "Mesh" => {
            let Some(placement) = doc
                .object(id)
                .and_then(|object| object.properties.get("Mesh"))
                .and_then(mesh_of)
                .map(|property| property.mesh().placement())
            else {
                return;
            };
            doc.set_property_derived(id, "Placement", Property::Placement(placement));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Envelope encoding
// ---------------------------------------------------------------------------

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_f64(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Bounds-checked forward reader over the envelope body.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(rest: &'a [u8]) -> Self {
        Reader { rest }
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        if self.rest.len() < count {
            return None;
        }
        let (head, tail) = self.rest.split_at(count);
        self.rest = tail;
        Some(head)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn remaining(&self) -> usize {
        self.rest.len()
    }

    fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }
}

fn restore(bytes: &[u8]) -> Option<Box<dyn ExtensionData>> {
    // An old or default value may have no bytes at all.
    if bytes.is_empty() {
        return Some(Box::new(MeshProperty::empty()));
    }
    // Native documents use the hand-written envelope; `.FCStd` members are the
    // raw `.bms` kernel dump. The two magics are disjoint, so the form is
    // unambiguous.
    if bytes.starts_with(MAGIC) {
        return restore_envelope(bytes);
    }
    Mesh::read_bms_from(bytes)
        .ok()
        .map(|mesh| Box::new(MeshProperty::new(mesh)) as Box<dyn ExtensionData>)
}

fn restore_envelope(bytes: &[u8]) -> Option<Box<dyn ExtensionData>> {
    let mut reader = Reader::new(bytes);
    if reader.take(MAGIC.len())? != MAGIC.as_slice() {
        return None;
    }
    if reader.u16()? != ENVELOPE_VERSION {
        return None;
    }

    let point_count = usize::try_from(reader.u64()?).ok()?;
    // Every point is three f64. Refuse an impossible count before allocating.
    if point_count.checked_mul(24)? > reader.remaining() {
        return None;
    }
    let mut points = Vec::with_capacity(point_count);
    for _ in 0..point_count {
        points.push(Vector3::new(reader.f64()?, reader.f64()?, reader.f64()?));
    }

    let facet_count = usize::try_from(reader.u64()?).ok()?;
    // Every facet is three u32.
    if facet_count.checked_mul(12)? > reader.remaining() {
        return None;
    }
    let mut facets = Vec::with_capacity(facet_count);
    for _ in 0..facet_count {
        facets.push([reader.u32()?, reader.u32()?, reader.u32()?]);
    }

    let base = Vector3::new(reader.f64()?, reader.f64()?, reader.f64()?);
    let q = [reader.f64()?, reader.f64()?, reader.f64()?, reader.f64()?];
    if !reader.is_empty() {
        return None;
    }

    // `new` re-runs the structural validation; a corrupt envelope is rejected
    // rather than returned as an invalid mesh.
    let mut mesh = Mesh::new(points, facets).ok()?;
    mesh.set_placement(Placement {
        base,
        rotation: Rotation { q, raw_axis: None },
    });
    Some(Box::new(MeshProperty::new(mesh)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::{Document, ObjectId, SavedDocument};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_path(name: &str) -> PathBuf {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "ferrocad-mesh-doc-{}-{unique}-{name}",
            std::process::id()
        ))
    }

    fn stored_mesh(doc: &Document, id: ObjectId) -> &Mesh {
        mesh_of(doc.object(id).unwrap().properties.get("Mesh").unwrap())
            .expect("the object owns a Mesh::PropertyMeshKernel")
            .mesh()
    }

    #[test]
    fn placement_and_the_mesh_transform_stay_in_sync() {
        crate::register();
        let mut doc = Document::new();
        let id = doc.add_object("MeshObj", FEATURE_TYPE);
        let mesh = Mesh::box_(1.0, 1.0, 1.0).unwrap();
        doc.set_property(id, "Mesh", make_mesh_property(MeshProperty::new(mesh)))
            .unwrap();
        assert_eq!(
            doc.object(id).unwrap().properties.get("Placement"),
            Some(&Property::Placement(Placement::identity())),
            "an identity mesh keeps the object placement"
        );

        // `Placement` assignment mirrors into the stored mesh transform.
        let moved = Placement::new(Vector3::new(1.0, 2.0, 3.0), Rotation::identity());
        doc.set_property(id, "Placement", Property::Placement(moved))
            .unwrap();
        assert_eq!(stored_mesh(&doc, id).placement(), moved);

        // `Mesh` assignment adopts the mesh's transform into `Placement`.
        let mut shifted = Mesh::box_(1.0, 1.0, 1.0).unwrap();
        let adopted = Placement::new(Vector3::new(-1.0, 0.0, 0.0), Rotation::identity());
        shifted.set_placement(adopted);
        doc.set_property(id, "Mesh", make_mesh_property(MeshProperty::new(shifted)))
            .unwrap();
        assert_eq!(
            doc.object(id).unwrap().properties.get("Placement"),
            Some(&Property::Placement(adopted))
        );

        // Undo restores both sides of the pair.
        doc.open_transaction_named("move");
        let later = Placement::new(Vector3::new(5.0, 5.0, 5.0), Rotation::identity());
        doc.set_property(id, "Placement", Property::Placement(later))
            .unwrap();
        doc.commit_transaction();
        assert_eq!(stored_mesh(&doc, id).placement(), later);
        assert!(doc.undo());
        assert_eq!(stored_mesh(&doc, id).placement(), adopted);
    }

    #[test]
    fn registers_the_property_and_object_types() {
        crate::register();
        assert!(property_types::contains(TYPE_NAME));
        assert!(object_registry::is_registered(FEATURE_TYPE));
    }

    #[test]
    fn the_envelope_round_trips_a_mesh_and_its_placement() {
        let mut mesh = Mesh::box_(2.0, 3.0, 4.0).unwrap();
        let placement = Placement::new(
            Vector3::new(1.0, 2.0, 3.0),
            Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), 0.5),
        );
        mesh.set_placement(placement);
        let property = MeshProperty::new(mesh.clone());

        let bytes = property.save();
        let restored = restore(&bytes).expect("the envelope restores");
        let restored = restored
            .as_any()
            .downcast_ref::<MeshProperty>()
            .expect("a MeshProperty");
        assert_eq!(restored.mesh(), &mesh);
        assert!(restored.mesh().is_solid());
    }

    #[test]
    fn an_empty_property_round_trips() {
        let property = MeshProperty::empty();
        let bytes = property.save();
        let restored = restore(&bytes).expect("the envelope restores");
        let restored = restored
            .as_any()
            .downcast_ref::<MeshProperty>()
            .expect("a MeshProperty");
        assert_eq!(restored, &property);

        // No bytes at all is the default value, not an error.
        let restored = restore(&[]).expect("empty bytes are the default");
        assert_eq!(
            restored
                .as_any()
                .downcast_ref::<MeshProperty>()
                .expect("a MeshProperty"),
            &MeshProperty::empty()
        );
    }

    #[test]
    fn a_corrupt_envelope_is_rejected() {
        assert!(restore(b"not a mesh envelope").is_none());

        let mut bytes = MeshProperty::empty().save();
        bytes[..MAGIC.len()].copy_from_slice(b"XXXXXXXXXX");
        assert!(restore(&bytes).is_none());
    }

    #[test]
    fn a_mesh_feature_gets_mesh_and_placement() {
        crate::register();
        let mut doc = Document::new();
        let id = doc.add_object("MeshObj", FEATURE_TYPE);
        let object = doc.object(id).unwrap();
        assert_eq!(
            mesh_of(object.properties.get("Mesh").unwrap()).unwrap(),
            &MeshProperty::empty()
        );
        assert_eq!(
            object.properties.get("Placement"),
            Some(&Property::Placement(Placement::identity()))
        );
    }

    #[test]
    fn a_mesh_round_trips_through_the_document_in_process() {
        crate::register();
        let mut doc = Document::new();
        let id = doc.add_object("MeshObj", FEATURE_TYPE);
        let mesh = Mesh::box_(2.0, 3.0, 4.0).unwrap();
        doc.set_property(
            id,
            "Mesh",
            make_mesh_property(MeshProperty::new(mesh.clone())),
        )
        .unwrap();

        assert_eq!(stored_mesh(&doc, id), &mesh);

        // Native JSON, in memory.
        let saved = doc.to_saved("MeshRoundTrip");
        let json = serde_json::to_string(&saved).unwrap();
        let saved: SavedDocument = serde_json::from_str(&json).unwrap();
        let restored = Document::from_saved(&saved);
        let restored_mesh = stored_mesh(&restored, id);
        assert_eq!(restored_mesh, &mesh);
        assert!(restored_mesh.is_solid());
    }

    #[test]
    fn a_mesh_round_trips_through_a_native_file() {
        crate::register();
        let mut doc = Document::new();
        let id = doc.add_object("MeshObj", FEATURE_TYPE);
        let mesh = Mesh::box_(1.0, 2.0, 3.0).unwrap();
        doc.set_property(
            id,
            "Mesh",
            make_mesh_property(MeshProperty::new(mesh.clone())),
        )
        .unwrap();

        let path = temp_path("mesh.ferrocad");
        doc.save_to_file("MeshFileRoundTrip", path.to_str().unwrap())
            .unwrap();
        let saved = Document::load_from_file(path.to_str().unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);

        let restored = Document::from_saved(&saved);
        let restored_mesh = stored_mesh(&restored, id);
        assert_eq!(restored_mesh, &mesh);
        assert_eq!(restored_mesh.volume(), 6.0);
        assert!(restored_mesh.is_solid());
    }

    /// A `Mesh::Feature` is persisted as `<Mesh file="MeshKernel.bms"/>` plus a
    /// raw `.bms` member, and restores without a temp file on the reader side.
    ///
    /// The `<Mesh>` element itself is asserted by
    /// `document::fcstd_write::tests::a_module_kind_selects_the_member_and_element`;
    /// ZIP member names are the only part of an archive readable without inflating
    /// `Document.xml`.
    #[test]
    fn a_mesh_round_trips_through_an_fcstd_file() {
        crate::register();
        let mut doc = Document::new();
        let id = doc.add_object("MeshObj", FEATURE_TYPE);
        let mut mesh = Mesh::box_(1.0, 2.0, 3.0).unwrap();
        let placement = Placement::new(
            Vector3::new(1.0, 2.0, 3.0),
            Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), 0.5),
        );
        mesh.set_placement(placement);
        doc.set_property(
            id,
            "Mesh",
            make_mesh_property(MeshProperty::new(mesh.clone())),
        )
        .unwrap();
        // `Mesh` assignment adopts the mesh transform into the object `Placement`.
        assert_eq!(
            doc.object(id).unwrap().properties.get("Placement"),
            Some(&Property::Placement(placement))
        );

        let saved = doc.to_saved("FcstdMesh");
        let bytes = ferrocad_core::fcstd_write::encode_fcstd(&saved).expect("encode .FCStd");
        // Member names are stored as plain ASCII in the ZIP headers.
        let archive = String::from_utf8_lossy(&bytes);
        assert!(archive.contains("MeshKernel.bms"), "the mesh is a .bms member");
        assert!(
            !archive.contains("PartShape"),
            "a mesh must not be saved as a Part member"
        );

        let path = temp_path("mesh.FCStd");
        std::fs::write(&path, &bytes).unwrap();
        let saved = ferrocad_core::fcstd::read_fcstd(path.to_str().unwrap()).expect("read .FCStd");
        let _ = std::fs::remove_file(&path);

        let restored = Document::from_saved(&saved);
        let restored_mesh = stored_mesh(&restored, id);
        assert_eq!(restored_mesh, &mesh, "the mesh survives .FCStd");
        assert!(restored_mesh.is_solid());
        assert_eq!(restored_mesh.placement(), placement);
        assert_eq!(
            restored.object(id).unwrap().properties.get("Placement"),
            Some(&Property::Placement(placement)),
            "the object Placement is authoritative and survives"
        );
    }
}
