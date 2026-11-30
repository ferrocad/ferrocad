//! The polyline's real commit path in the browser: the shell's `interaction` hook
//! resolves the provider and the workbench draws the wire and its extrusion.
//!
//! This is the path the reported failure came from — the wire proxy reads
//! `float(obj.Thickness)`, and a text-only property read made that a
//! `could not convert string to float: '10 mm'`.

use ferrocad_core::Document;
use serde_json::Value;

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

fn clear_registry() {
    let mut registry = ferrocad_core::application()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    for name in registry.names() {
        registry.close_document(&name);
    }
}

fn evaluate(host: &ferrocad_shell_pywasm::PywasmScriptHost, code: &str) -> Value {
    let answer = host.call("evaluate", &[code]).expect("evaluate runs");
    serde_json::from_str(&answer).expect("evaluate returns JSON")
}

#[test]
fn a_polyline_commit_builds_the_wire_and_its_extrusion() {
    let _guard = serial();
    clear_registry();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::live_as("ferrocad_parametric").expect("boot");
            ferrocad_core::application()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert_document("Bridge", Document::new());

            let answer = evaluate(
                &host,
                r#"
import json
import ferrocad_shell

points = [0.0, 0.0, 0.0, 60.0, 0.0, 0.0, 60.0, 40.0, 0.0]
reply = json.loads(
    ferrocad_shell.interaction("", "polyline", "create", "", json.dumps(points))
)
doc = FreeCAD.ActiveDocument
solid = doc.getObject(reply.get("feature") or "")
wire = doc.getObject("Polyline")
print(reply.get("ok"), reply.get("error"))
print(wire is not None, solid is not None)
# The wire's thickness has to be a value `float()` accepts (a `Quantity`, not the
# text "10 mm"), and the pad the kernel built from it has to have a volume.
print(solid.TypeId, float(wire.Thickness) > 0.0, float(solid.Shape.Volume) > 0.0)
"#,
            );
            assert_eq!(answer["ok"], true, "{answer}");
            assert_eq!(
                answer["output"].as_str().unwrap_or_default(),
                "True None\nTrue True\nPart::Extrusion True True",
                "{answer}"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
