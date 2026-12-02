//! Import-style `Part::*` object types: BREP, STEP, IGES and curve networks.
//!
//! Upstream keeps these in `FeaturePartImportBrep.cpp`, `FeaturePartImportStep.cpp`,
//! `FeaturePartImportIges.cpp` and `FeaturePartCurveNet.cpp`. Each is a
//! `Part::Feature` with a single `FileName` (`App::PropertyString` in the C++
//! sources — deliberately **not** `PropertyFileIncluded`, which would copy the file
//! into the document) and an `execute` that reads the file and stores the result in
//! `Shape`.
//!
//! | Type | File handling |
//! | --- | --- |
//! | `Part::ImportBrep` | the file text, through `from_brep_string` |
//! | `Part::ImportStep` | the file bytes, through `from_step_bytes` |
//! | `Part::ImportIges` | the file bytes, through `from_iges_bytes` |
//! | `Part::CurveNet` | extension dispatch: `.brp`/`.brep`, `.stp`/`.step`, `.igs`/`.iges` |
//!
//! `Part::CurveNet` is the extension-dispatch form of `Part.read`: it picks the
//! reader from the suffix, case-insensitively. Upstream's `TopoShape::read` also
//! recognises some further suffixes; those are not in the seam, so they leave the
//! object invalid rather than being guessed at.
//!
//! A missing, unreadable or undecodable file marks the object invalid and leaves an
//! empty output `Shape`, matching the other derived document wrappers in this
//! crate. `Placement` is a normal `Part::Feature` placement and is baked into the
//! stored shape, as the simple primitives do.

use std::path::Path;
use std::sync::Arc;

use ferrocad_core::object_registry::{self, ObjectType};
use ferrocad_core::{Document, ObjectId, Property, prop_status};
use ferrocad_geom::Shape;
use ferrocad_types::Placement;

use crate::{ShapeProperty, backend, make_shape_property};

/// `Part::ImportBrep`: read a BREP file.
pub(crate) const IMPORT_BREP_TYPE: &str = "Part::ImportBrep";
/// `Part::ImportStep`: read a STEP file.
pub(crate) const IMPORT_STEP_TYPE: &str = "Part::ImportStep";
/// `Part::ImportIges`: read an IGES file.
pub(crate) const IMPORT_IGES_TYPE: &str = "Part::ImportIges";
/// `Part::CurveNet`: read a BREP/STEP/IGES file chosen by its extension.
pub(crate) const CURVE_NET_TYPE: &str = "Part::CurveNet";

/// Register the four import types (called from [`crate::register`]).
pub(crate) fn register() {
    object_registry::register(IMPORT_BREP_TYPE, Arc::new(ImportBrep));
    object_registry::register(IMPORT_STEP_TYPE, Arc::new(ImportStep));
    object_registry::register(IMPORT_IGES_TYPE, Arc::new(ImportIges));
    object_registry::register(CURVE_NET_TYPE, Arc::new(CurveNet));
}

/// The object's `Placement`, if it has one.
fn placement_property(doc: &Document, id: ObjectId) -> Option<Placement> {
    match doc
        .object(id)
        .and_then(|object| object.properties.get("Placement"))
    {
        Some(Property::Placement(placement)) => Some(*placement),
        _ => None,
    }
}

/// Bake `placement` into `shape` and store it as the object's `Shape`.
fn store(doc: &mut Document, id: ObjectId, result: Result<Shape, String>) {
    match result {
        Ok(shape) => {
            let shape = match placement_property(doc, id) {
                Some(placement) => backend().place(&shape, &placement).unwrap_or(shape),
                None => shape,
            };
            doc.set_property_raw(
                id,
                "Shape",
                make_shape_property(ShapeProperty::new(shape)),
            );
        }
        Err(_) => {
            doc.mark_invalid(id);
            doc.set_property_raw(
                id,
                "Shape",
                make_shape_property(ShapeProperty::empty()),
            );
        }
    }
}

/// The shared `Part::Feature` tail of every import's properties.
fn with_feature_properties(
    mut own: Vec<(String, Property, u32)>,
) -> Vec<(String, Property, u32)> {
    own.push((
        "Placement".to_string(),
        Property::Placement(Placement::identity()),
        prop_status::NONE,
    ));
    own.push((
        "Shape".to_string(),
        make_shape_property(ShapeProperty::empty()),
        prop_status::NONE,
    ));
    own
}

/// The `FileName` property, or the empty string when it is absent/another kind.
fn file_name(doc: &Document, id: ObjectId) -> String {
    match doc.object(id).and_then(|object| object.properties.get("FileName")) {
        Some(Property::String(value)) => value.clone(),
        _ => String::new(),
    }
}

/// The bytes of `path`, or an error that `execute` turns into an invalid object.
fn read_file(path: &str) -> Result<Vec<u8>, String> {
    if path.is_empty() {
        return Err("no file name".to_string());
    }
    std::fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))
}

/// The UTF-8 text of `path`.
fn read_text_file(path: &str) -> Result<String, String> {
    let bytes = read_file(path)?;
    String::from_utf8(bytes).map_err(|_| format!("{path} is not valid UTF-8"))
}

/// The reader `Part::CurveNet` selects from the lower-case file extension.
fn load_by_extension(path: &str) -> Result<Shape, String> {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("{path} has no extension"))?;
    let kernel = backend();
    match extension.as_str() {
        // `Part.read` uses the kernel's own BREP loader, which accepts both the
        // text and the binary BREP encodings.
        "brp" | "brep" => {
            let bytes = read_file(path)?;
            kernel
                .load_shape(&bytes)
                .ok_or_else(|| format!("{path} is not a valid BREP shape"))
        }
        "stp" | "step" => {
            let bytes = read_file(path)?;
            kernel
                .from_step_bytes(&bytes)
                .map_err(|error| format!("cannot read {path}: {error}"))
        }
        "igs" | "iges" => {
            let bytes = read_file(path)?;
            kernel
                .from_iges_bytes(&bytes)
                .map_err(|error| format!("cannot read {path}: {error}"))
        }
        other => Err(format!("cannot read {path}: unsupported extension .{other}")),
    }
}

// ---------------------------------------------------------------------------
// Part::ImportBrep
// ---------------------------------------------------------------------------

struct ImportBrep;

impl ObjectType for ImportBrep {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![(
            "FileName".to_string(),
            Property::String(String::new()),
            prop_status::NONE,
        )])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("ImportBrep".to_string(), format!("Part import BREP {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let path = file_name(doc, id);
            let text = read_text_file(&path)?;
            backend()
                .from_brep_string(&text)
                .map_err(|error| format!("cannot read {path}: {error}"))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::ImportStep
// ---------------------------------------------------------------------------

struct ImportStep;

impl ObjectType for ImportStep {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![(
            "FileName".to_string(),
            Property::String(String::new()),
            prop_status::NONE,
        )])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("ImportStep".to_string(), format!("Part import STEP {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let path = file_name(doc, id);
            let bytes = read_file(&path)?;
            backend()
                .from_step_bytes(&bytes)
                .map_err(|error| format!("cannot read {path}: {error}"))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::ImportIges
// ---------------------------------------------------------------------------

struct ImportIges;

impl ObjectType for ImportIges {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![(
            "FileName".to_string(),
            Property::String(String::new()),
            prop_status::NONE,
        )])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("ImportIges".to_string(), format!("Part import IGES {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let path = file_name(doc, id);
            let bytes = read_file(&path)?;
            backend()
                .from_iges_bytes(&bytes)
                .map_err(|error| format!("cannot read {path}: {error}"))
        })();
        store(doc, id, result);
    }
}

// ---------------------------------------------------------------------------
// Part::CurveNet
// ---------------------------------------------------------------------------

struct CurveNet;

impl ObjectType for CurveNet {
    fn default_properties(&self) -> Vec<(String, Property, u32)> {
        with_feature_properties(vec![(
            "FileName".to_string(),
            Property::String(String::new()),
            prop_status::NONE,
        )])
    }

    fn property_meta(&self, name: &str) -> Option<(String, String)> {
        Some(("CurveNet".to_string(), format!("Part curve net {name}")))
    }

    fn execute(&self, doc: &mut Document, id: ObjectId) {
        if doc.object(id).is_none() {
            return;
        }
        let result = (|| -> Result<Shape, String> {
            let path = file_name(doc, id);
            load_by_extension(&path)
        })();
        store(doc, id, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_core::Document;
    use ferrocad_occt::OcctBackend;

    /// Compose Part with OCCT (as an application would).
    fn setup() {
        crate::register(Arc::new(OcctBackend::new()));
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ferrocad-part-io-{}-{name}", std::process::id()))
    }

    fn stored_shape(doc: &Document, id: ObjectId) -> Shape {
        crate::shape_of(doc.object(id).unwrap().properties.get("Shape").unwrap())
            .unwrap()
            .shape()
            .expect("the import produced a shape")
    }

    fn volume(shape: &Shape) -> f64 {
        backend()
            .mass_properties(shape)
            .expect("mass properties")
            .volume
    }

    fn import(doc: &mut Document, type_id: &str, name: &str, path: &std::path::Path) -> ObjectId {
        let id = doc.add_object(name, type_id);
        doc.set_property(
            id,
            "FileName",
            Property::String(path.to_string_lossy().into_owned()),
        )
        .unwrap();
        id
    }

    #[test]
    fn registers_the_four_import_part_types() {
        setup();
        for type_id in [
            IMPORT_BREP_TYPE,
            IMPORT_STEP_TYPE,
            IMPORT_IGES_TYPE,
            CURVE_NET_TYPE,
        ] {
            assert!(
                object_registry::is_registered(type_id),
                "{type_id} is not registered"
            );
        }
    }

    #[test]
    fn the_imports_declare_a_string_file_name() {
        setup();
        let mut doc = Document::new();
        for (type_id, name) in [
            (IMPORT_BREP_TYPE, "DeclarationBrep"),
            (IMPORT_STEP_TYPE, "DeclarationStep"),
            (IMPORT_IGES_TYPE, "DeclarationIges"),
            (CURVE_NET_TYPE, "DeclarationCurveNet"),
        ] {
            let id = doc.add_object(name, type_id);
            let object = doc.object(id).unwrap();
            assert_eq!(
                object.properties.get("FileName"),
                Some(&Property::String(String::new())),
                "{type_id} declares an empty FileName"
            );
            assert!(
                object.properties.get("Placement").is_some(),
                "{type_id} has the Part::Feature placement"
            );
            assert!(
                crate::shape_of(object.properties.get("Shape").unwrap())
                    .unwrap()
                    .shape()
                    .is_none(),
                "{type_id} starts with an empty Shape"
            );
        }
    }

    #[test]
    fn a_part_import_brep_executes_into_the_file_shape() {
        setup();
        let source = backend().make_box(2.0, 3.0, 4.0).expect("a box");
        let brep = backend().brep_string(&source).expect("BREP text");
        // `from_brep_string` reads the text encoding, so the fixture is written
        // as text just as `exportBrep` does.
        let path = temp_path("box.brep");
        std::fs::write(&path, brep).expect("write the BREP fixture");

        let mut doc = Document::new();
        let id = import(&mut doc, IMPORT_BREP_TYPE, "ImportedBrep", &path);
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert!((volume(&shape) - 24.0).abs() < 1e-6);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_part_import_step_executes_into_the_file_shape() {
        setup();
        let source = backend().make_box(2.0, 3.0, 4.0).expect("a box");
        let step = backend().step_bytes(&source).expect("STEP bytes");
        assert!(!step.is_empty(), "the writer produced STEP bytes");
        let path = temp_path("box.step");
        std::fs::write(&path, step).expect("write the STEP fixture");

        let mut doc = Document::new();
        let id = import(&mut doc, IMPORT_STEP_TYPE, "ImportedStep", &path);
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert!((volume(&shape) - 24.0).abs() < 1e-3);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_part_curve_net_dispatches_on_the_extension() {
        setup();
        let source = backend().make_box(2.0, 3.0, 4.0).expect("a box");
        let brep = backend().brep_string(&source).expect("BREP text");
        let path = temp_path("net.brp");
        std::fs::write(&path, brep).expect("write the BREP fixture");

        let mut doc = Document::new();
        let id = import(&mut doc, CURVE_NET_TYPE, "CurveNet", &path);
        doc.recompute().unwrap();

        assert!(!doc.object(id).unwrap().invalid);
        let shape = stored_shape(&doc, id);
        assert!((volume(&shape) - 24.0).abs() < 1e-6);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_file_marks_the_import_invalid() {
        setup();
        let path = temp_path("missing.brep");
        let _ = std::fs::remove_file(&path);

        for (type_id, name) in [
            (IMPORT_BREP_TYPE, "MissingBrep"),
            (IMPORT_STEP_TYPE, "MissingStep"),
            (IMPORT_IGES_TYPE, "MissingIges"),
            (CURVE_NET_TYPE, "MissingCurveNet"),
        ] {
            let mut doc = Document::new();
            let id = import(&mut doc, type_id, name, &path);
            doc.recompute().unwrap();
            assert!(doc.object(id).unwrap().invalid, "{type_id} must be invalid");
        }
    }

    #[test]
    fn a_curve_net_with_an_unknown_extension_is_invalid() {
        setup();
        let path = temp_path("unknown.xyz");
        std::fs::write(&path, b"not a shape").expect("write the fixture");

        let mut doc = Document::new();
        let id = import(&mut doc, CURVE_NET_TYPE, "UnknownCurveNet", &path);
        doc.recompute().unwrap();
        assert!(doc.object(id).unwrap().invalid);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_undecodable_brep_marks_the_import_invalid() {
        setup();
        let path = temp_path("garbage.brep");
        std::fs::write(&path, b"not a brep").expect("write the fixture");

        let mut doc = Document::new();
        let id = import(&mut doc, IMPORT_BREP_TYPE, "GarbageBrep", &path);
        doc.recompute().unwrap();
        assert!(doc.object(id).unwrap().invalid);
        let _ = std::fs::remove_file(&path);
    }
}
