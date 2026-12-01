//! The browser's `Part` is the shared class set, with no native classes behind it.
//!
//! `native_shapes.rs` no longer defines `Shape`, `Surface`, `Curve` or the `make*`
//! constructors: `install` fills those names from `Part._shared` because the module does
//! not define them. This pins what a script sees — the class identity, the `isinstance`
//! checks shared workbenches write, and the per-kind members (a plane has no `Radius`).

use ferrocad_core::Document;
use serde_json::Value;

#[test]
fn the_browser_hands_out_the_shared_part_classes() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            ferrocad_part::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new()));
            {
                let mut registry = ferrocad_core::application()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                for name in registry.names() {
                    registry.close_document(&name);
                }
                registry.insert_document("SharedClasses", Document::new());
                registry.set_active("SharedClasses");
            }
            let host = ferrocad_shell_pywasm::live().expect("the interpreter boots");
            let answer = host
                .call(
                    "evaluate",
                    &["import Part\n\
                       box = Part.makeBox(10.0, 10.0, 10.0)\n\
                       face = box.Faces[0]\n\
                       edge = box.Edges[0]\n\
                       plane = face.Surface\n\
                       print(\n\
                           isinstance(box, Part.Shape),\n\
                           Part.Shape is Part._shared.Shape,\n\
                           Part.makeBox is Part._shared.makeBox,\n\
                       )\n\
                       print(\n\
                           isinstance(plane, Part.Surface),\n\
                           isinstance(edge.Curve, Part.Curve),\n\
                       )\n\
                       print(\n\
                           hasattr(plane, \"Radius\"),\n\
                           hasattr(plane, \"Axis\"),\n\
                       )\n\
                       cylinder = Part.makeCylinder(10.0, 20.0)\n\
                       lateral = [f for f in cylinder.Faces if hasattr(f.Surface, \"Radius\")]\n\
                       print(len(lateral) == 1, round(lateral[0].Surface.Radius, 3))\n"],
                )
                .expect("evaluate runs");
            let answer: Value = serde_json::from_str(&answer).expect("evaluate returns JSON");
            assert_eq!(answer["ok"], true, "{}", answer["output"]);
            assert_eq!(
                answer["output"].as_str().unwrap_or_default().trim(),
                "True True True\nTrue True\nFalse True\nTrue 10.0",
                "the browser's Part is the shared class set"
            );
        })
        .expect("thread")
        .join()
        .expect("join");
}
