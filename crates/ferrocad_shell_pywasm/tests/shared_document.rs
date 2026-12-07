//! `FreeCAD._shared`'s document surface, before the facade hands it out.
//!
//! `python/FreeCAD/__init__.py`'s `_shared` classes are the browser's document from
//! Phase 3 on, so this exercises them directly while the native `PyDocument` still
//! serves `FreeCAD.ActiveDocument`: object/document identity, the proxy slot and
//! `recompute` drain, `ViewObject` forwarding (including `_view_style`'s patched
//! descriptors), the native `Meta`/`settings` hooks, and the fixed-payload read path.

use ferrocad_core::Document;
use ferrocad_shell_api::app::ScriptHost;
use ferrocad_shell_pywasm::PywasmScriptHost;

/// The registry and `DOCUMENT_META` are process state; one test at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

fn with_host<R: Send + 'static>(f: impl FnOnce(&PywasmScriptHost) -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            f(&host)
        })
        .expect("a worker thread")
        .join()
        .expect("no panic")
}

fn output(host: &PywasmScriptHost, code: &str) -> String {
    let answer = host.evaluate(code).expect("evaluate runs");
    assert!(answer.ok, "{code}: {}", answer.output);
    answer.output
}

fn refused(host: &PywasmScriptHost, code: &str) -> String {
    let answer = host.evaluate(code).expect("evaluate runs");
    assert!(!answer.ok, "{code} should have raised: {}", answer.output);
    answer.output
}

fn clear_registry() {
    let mut registry = ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    for name in registry.names() {
        registry.close_document(&name);
    }
}

fn open_document(name: &str) {
    ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert_document(name, Document::new());
}

#[test]
fn objects_and_links_keep_their_identity() {
    let _guard = serial();
    clear_registry();
    with_host(|host| {
        open_document("Identity");

        let text = output(
            host,
            r#"
from FreeCAD._shared import Document

doc = Document()
print(doc is Document(), Document("Identity") is doc)
widget = doc.addObject("App::FeatureTest", "Widget")
print(doc.getObject("Widget") is widget, doc.Objects[0] is widget)
other = doc.addObject("App::FeatureTest", "Other")
widget.addProperty("App::PropertyLink", "Ally", "Base", "Link")
widget.Ally = other
print(widget.Ally is other, widget.Ally is doc.getObject("Other"))
print(doc.getObject("Nope") is None)
"#,
        );
        assert_eq!(
            text,
            "True True\nTrue True\nTrue True\nTrue",
            "{text}"
        );

        // A delete drops the wrapper: a re-created name is a distinct object.
        let text = output(
            host,
            r#"
doc = Document()
old = doc.getObject("Other")
doc.removeObject("Other")
print(doc.getObject("Other") is None)
fresh = doc.addObject("App::FeatureTest", "Other")
print(fresh is not old, fresh is doc.getObject("Other"))
"#,
        );
        assert_eq!(text, "True\nTrue True", "{text}");
    });
}

#[test]
fn a_python_proxy_rebuilds_and_reports_failure() {
    let _guard = serial();
    clear_registry();
    with_host(|host| {
        open_document("Proxy");

        let text = output(
            host,
            r#"
from FreeCAD._shared import Document

seen = []

class Good:
    def execute(self, obj):
        seen.append(obj.Name)

class Bad:
    def execute(self, obj):
        raise RuntimeError("boom")

doc = Document()
good = doc.addObject("Part::FeaturePython", "Good", Good())
print(good.Proxy is not None)
doc.recompute()
print(seen)
bad = doc.addObject("Part::FeaturePython", "Bad", Bad())
doc.recompute()
print("Invalid" in bad.State, "boom" in bad.getStatusString())
print(good.isValid(), bad.isValid())
print("boom" in (doc.getErrorDescription(bad) or ""))
"#,
        );
        assert_eq!(text, "True\n['Good']\nTrue True\nTrue False\nTrue", "{text}");

        // Removing the object drops its proxy, so a re-created name starts clean.
        let text = output(
            host,
            r#"
doc = Document()
doc.removeObject("Good")
rebuilt = doc.addObject("Part::FeaturePython", "Good")
print(rebuilt.Proxy is None)
"#,
        );
        assert_eq!(text, "True", "{text}");
    });
}

#[test]
fn view_object_forwards_and_keeps_its_object() {
    let _guard = serial();
    clear_registry();
    with_host(|host| {
        open_document("ViewShared");

        let text = output(
            host,
            r#"
import Part
from FreeCAD._shared import Document

print(Part.makeBox(1, 1, 1).ShapeType)
doc = Document()
box = doc.addObject("Part::Box", "Box")
vo = box.ViewObject
print(vo.Object is box, vo.Object.Document is doc)
vo.Visibility = False
print(vo.Visibility, box.Visibility)
box.ShapeColor = (0.0, 1.0, 0.0)
print(tuple(round(v, 3) for v in vo.ShapeColor))
vo.LineColor = (1.0, 0.0, 0.0)
vo.LineWidth = 3
print(tuple(round(v, 3) for v in vo.LineColor), vo.LineWidth)
print("LineColor" in vo.PropertiesList, vo.listDisplayModes())
"#,
        );
        assert_eq!(
            text,
            "Solid\nTrue True\nFalse False\n(0.0, 1.0, 0.0, 1.0)\n\
             (1.0, 0.0, 0.0, 1.0) 3\n\
             True ['Flat Lines', 'Shaded', 'Wireframe', 'Points']",
            "{text}"
        );

        // The registry is what the viewport draws.
        let handle = {
            let registry = ferrocad_core::application()
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            registry
                .get(registry.active().expect("an active document"))
                .expect("the document is open")
        };
        let document = handle.lock().unwrap_or_else(|error| error.into_inner());
        let id = document.get_by_name("Box").expect("the box exists");
        let object = document.object(id).expect("the box");
        let color = ferrocad_core::effective_color(object).expect("a view state");
        assert_eq!(color, [0.0, 1.0, 0.0, 1.0]);
        assert!(!ferrocad_core::drawable(&document).contains(&id));
    });
}

#[test]
fn meta_and_settings_use_the_native_store() {
    let _guard = serial();
    clear_registry();
    with_host(|host| {
        open_document("MetaShared");

        let text = output(
            host,
            r#"
from FreeCAD._shared import Document

doc = Document()
doc.Meta = {"Style": "a"}
settings = doc.settings("FerroCAD.Annotation")
settings.setString("Style", "b")
settings.setInt("Size", 12)
print(settings.getString("Style"), settings.getInt("Size"))
print(sorted(doc.Meta.keys()))
"#,
        );
        assert_eq!(
            text,
            "b 12\n['FerroCAD.Annotation.Size', 'FerroCAD.Annotation.Style', 'Style']",
            "{text}"
        );

        let traceback = refused(host, "Document().Meta = [1, 2]\n");
        assert!(traceback.contains("Meta must be a dict"), "{traceback}");
        let traceback = refused(host, "Document().settings('bad name')\n");
        assert!(
            traceback.contains("invalid settings namespace"),
            "{traceback}"
        );
    });
}

#[test]
fn the_history_and_drawable_reads_come_from_the_payload() {
    let _guard = serial();
    clear_registry();
    with_host(|host| {
        open_document("History");

        let text = output(
            host,
            r#"
from FreeCAD._shared import Document

doc = Document()
box = doc.addObject("Part::Box", "Box")
print(doc.UndoCount >= 1, type(doc.RedoCount).__name__)
print("Box" in doc.drawableObjects())
box.ViewObject.Visibility = False
print("Box" in doc.drawableObjects())
print(doc.FileName == "", doc.ActiveObject is None)
doc.openTransaction("Edit")
doc.commitTransaction()
doc.abortTransaction()
print("ok")
"#,
        );
        assert_eq!(text, "True int\nTrue\nFalse\nTrue True\nok", "{text}");
    });
}

#[test]
fn dag_neighbours_and_touch() {
    let _guard = serial();
    clear_registry();
    with_host(|host| {
        open_document("Dag");

        let text = output(
            host,
            r#"
from FreeCAD._shared import Document

doc = Document()
target = doc.addObject("App::FeatureTest", "Target")
holder = doc.addObject("App::FeatureTest", "Holder")
holder.addProperty("App::PropertyLink", "Base", "Base", "Link")
holder.Base = target
print([o.Name for o in target.InList], [o.Name for o in holder.OutList])
print(target.InList[0] is holder, holder.OutList[0] is target)
target.touch()
print("Touched" in target.State)
target.purgeTouched()
print("Touched" in target.State)
"#,
        );
        assert_eq!(text, "['Holder'] ['Target']\nTrue True\nTrue\nFalse", "{text}");
    });
}

#[test]
fn transactions_group_and_undo_on_the_shared_document() {
    let _guard = serial();
    clear_registry();
    with_host(|host| {
        open_document("Transactions");

        let text = output(
            host,
            r#"
from FreeCAD._shared import Document

doc = Document()
w = doc.addObject("App::FeatureTest", "W")
w.addProperty("App::PropertyFloat", "F")
w.F = 11.0
before = doc.UndoCount
doc.openTransaction("Pair")
w.F = 12.0
w.F = 13.0
doc.commitTransaction()
print(doc.UndoCount - before, doc.UndoNames[0])
doc.undo()
print(w.F, doc.RedoCount)
doc.redo()
print(w.F)

doc.openTransaction("Abort")
w.F = 99.0
doc.abortTransaction()
print(w.F)
"#,
        );
        assert_eq!(text, "1 Pair\n11.0 1\n13.0\n13.0", "{text}");
    });
}

#[test]
fn a_fixed_payload_document_reads_without_a_registry() {
    // The sample host has no registry document; the native module answers read verbs
    // from its payload, so the shared class is complete there too.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::new().expect("the sample host boots");
            let text = output(
                &host,
                r#"
from FreeCAD._shared import Document

doc = Document()
print(doc.Name, doc.getObject("Box").Name, doc.getObject("Box").Length)
print(doc.getObject("Box") is doc.getObject("Box"), len(doc.Objects) >= 1)
print(type(doc.UndoCount).__name__, type(doc.RedoCount).__name__)
"#,
            );
            assert_eq!(
                text,
                "Sample Box 10 mm\nTrue True\nint int",
                "{text}"
            );

            // A write is still the read-only refusal, not a silent no-op.
            let traceback = refused(&host, "Document().getObject('Box').Length = 5\n");
            assert!(traceback.contains("read-only"), "{traceback}");
        })
        .expect("a worker thread")
        .join()
        .expect("no panic");
}
