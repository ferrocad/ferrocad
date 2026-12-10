//! A browser workbench: the Parametric app script over the sample document.

use ferrocad_python_host::PythonRuntime;
use ferrocad_shell_api::Surface;
use ferrocad_shell_api::app::ScriptHost;
use ferrocad_shell_pywasm::RustPythonRuntime;
use serde_json::Value;

/// The document registry is process-wide; the two tests that insert a document take this
/// one at a time (cargo runs the tests in one process, in parallel).
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

/// The script the browser boots by default registers the Parametric creation commands,
/// exposes the datum hook (so the edition, not the document half, owns it), and reads
/// the same sample tree the document half does.
#[test]
fn the_parametric_script_registers_its_creation_commands() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let runtime =
                RustPythonRuntime::new_as("ferrocad_parametric").expect("boot the edition");
            assert_eq!(runtime.entry(), "ferrocad_parametric");
            let commands = runtime
                .call(
                    "evaluate",
                    &["import FreeCADGui; print(sorted(FreeCADGui.listCommands()))"],
                )
                .expect("evaluate");
            for id in ["Part_Box", "Part_Cylinder", "Part_Sphere", "Part_Cone"] {
                assert!(commands.contains(id), "{id} is not registered: {commands}");
            }
            assert!(
                runtime.has_function("add_datum_plane"),
                "the edition owns the datum hook"
            );
            let tree = runtime.call("model_tree", &[]).expect("model_tree");
            assert!(tree.contains("Params"), "the sample tree: {tree}");
        })
        .expect("thread")
        .join()
        .expect("join");
}

#[test]
fn the_creation_commands_fill_the_solid_pill() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::new_as("ferrocad_parametric").expect("host");
            let commands = host.commands();
            let command = commands
                .iter()
                .find(|command| command.id == "Part_Box")
                .expect("Part_Box");
            assert_eq!(command.surface(), Surface::Creation);
            assert_eq!(command.category, "Solid");
        })
        .expect("thread")
        .join()
        .expect("join");
}

#[test]
fn an_unknown_app_script_is_refused() {
    let error = match RustPythonRuntime::new_as("not_an_edition") {
        Ok(_) => panic!("an unknown app script was accepted"),
        Err(error) => error,
    };
    assert!(error.contains("unknown app script"), "{error}");
}

/// A `Part::FeaturePython` rebuilds through its proxy during recompute: the browser has no
/// `ferrocad_part_py`, so the type is registered here and the interpreter runs
/// `proxy.execute(obj)`, exactly as the desktop binding does. This is the polyline's
/// mechanism.
#[test]
fn a_python_feature_rebuilds_through_its_proxy() {
    let _guard = serial();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::live_as("ferrocad_parametric").expect("boot");
            ferrocad_core::application()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert_document("Bridge", ferrocad_core::Document::new());

            let answer = host
                .call(
                    "evaluate",
                    &[r#"import Part
class P:
    def execute(self, obj):
        obj.Shape = Part.makeBox(2, 3, 4)
doc = FreeCAD.ActiveDocument
o = doc.addObject('Part::FeaturePython', 'Proxy', P(), None)
o.Placement = FreeCAD.Placement(FreeCAD.Vector(0, 0, 5), FreeCAD.Rotation())
doc.recompute()
fresh = doc.getObject('Proxy')
# The proxy's local shape is baked at the object's placement, as upstream does.
print(
    round(fresh.Shape.Volume, 1),
    'Invalid' in fresh.State,
    round(fresh.Shape.BoundBox.ZMin, 1),
    round(fresh.Placement.Base.z, 1),
)
"#],
                )
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{answer}");
            assert_eq!(
                answer["output"].as_str().unwrap_or_default(),
                "24.0 False 5.0 5.0",
                "{answer}"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
/// its baked `Shape`, declares the display properties with `addProperty`, and assigns the
/// enumeration/colour/placement through the typed doorway. This is the path the browser's
/// creation pill drives, and it used to fail at the missing `addProperty` and the
/// text-only property write.
#[test]
fn the_creation_command_builds_a_box_in_the_browser_document() {
    let _guard = serial();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::live_as("ferrocad_parametric")
                .expect("boot the edition over the registry");
            ferrocad_core::application()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert_document("Bridge", ferrocad_core::Document::new());

            let answer = host
                .call(
                    "evaluate",
                    &["import ferrocad_parametric\n\
                       box = ferrocad_parametric.makeBox(10, 20, 30)\n\
                       print(box.Name, round(box.Shape.Volume, 1), box.DisplayMode)"],
                )
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{answer}");
            assert_eq!(
                answer["output"].as_str().unwrap_or_default(),
                "Box 6000.0 ShadedWithEdges",
                "{answer}"
            );

            // The declared properties are real rows, not just instance attributes.
            let rows: Value = serde_json::from_str(
                &host.call("properties", &["Box"]).expect("properties runs"),
            )
            .expect("properties returns JSON");
            let row = |name: &str| {
                rows.as_array()
                    .into_iter()
                    .flatten()
                    .find(|row| row["name"] == name)
                    .unwrap_or_else(|| panic!("{name} is a row: {rows}"))
            };
            assert_eq!(row("DisplayMode")["type"], "App::PropertyEnumeration");
            assert!(
                row("Color")["type"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("App::PropertyColor"),
                "{rows}"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}

/// The Sculpt app script boots in the browser's interpreter: the cage is a
/// `Mesh::FeaturePython`, the skin a `Part::FeaturePython`, and the body adopts the
/// skin as its base. The geometry is built through the shared `Part` classes
/// (`GeometryBackend`), which is what lets the same script run on the WIT kernel.
#[test]
fn the_sculpt_script_boots_the_cage_sample() {
    let _guard = serial();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            // Insert the document *before* the runtime boots: the shared facade caches
            // the active document when the console namespace is seeded.
            let (document, _handle) = {
                let mut application = ferrocad_core::application()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                for name in application.names() {
                    application.close_document(&name);
                }
                application.insert_document("Sample", ferrocad_core::Document::new())
            };
            let host = ferrocad_shell_pywasm::live_as("ferrocad_sculpt").expect("boot");
            // `live_as` boots the document half; the app script's `seed_sample` adds
            // its own objects to the active document (the shell calls it at boot).
            let boot = host.bootstrap().expect("bootstrap runs").expect("a sample");
            assert_eq!(boot.document, document);
            let answer = host
                .call(
                    "evaluate",
                    &[r#"import FreeCAD, FerroCAD
doc = FreeCAD.getDocument("Sample")
assert doc is not None, [d.Name for d in FreeCAD.listDocuments()]
cage = doc.getObject("SculptCage")
skin = doc.getObject("SculptSkin")
body = doc.getObject("SculptBody")
assert cage is not None and skin is not None and body is not None, doc.Objects
assert cage.TypeId == "Mesh::FeaturePython", cage.TypeId
assert skin.TypeId == "Part::FeaturePython", skin.TypeId
assert body.Shape.isValid(), body.getStatusString()
assert body.Shape.Volume > 0.0, body.Shape.Volume
row = FerroCAD.display_mesh(cage)
assert row is not None, "the cage publishes a display row"
parts = row["parts"]
points = sum(1 for name in parts if name.startswith("Point"))
edges = sum(1 for name in parts if name.startswith("Edge"))
faces = sum(1 for name in parts if name.startswith("Face"))
assert points == 8 and edges >= 12 and faces == 6, (points, edges, faces)
print("sculpt ok", round(body.Shape.Volume, 3), points, edges, faces)
"#],
                )
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{answer}");
            assert!(
                answer["output"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("sculpt ok"),
                "{answer}"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
