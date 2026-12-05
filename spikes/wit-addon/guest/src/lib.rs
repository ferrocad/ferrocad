//! Minimal guest for the addon WIT pilot.
//!
//! Two mutually exclusive modules, chosen by the `document-import` feature:
//!
//! * `imported` (default) uses `wit-import/addon.wit`, which imports
//!   `document.call`. This is the addon shape the current bundle has.
//! * `export_only` (`--no-default-features`) uses `wit-export/addon.wit`,
//!   which has no imports. This is the kernel shape, and the one whose inner
//!   core module's import section answers the zero-import-gate question.
//!
//! The toy workbench is intentionally trivial: commands, one triangle, a
//! pointer event. The interesting output is the component binary and its
//! nested core module, not the geometry.

#[cfg(feature = "document-import")]
mod imported {
    wit_bindgen::generate!({
        path: "../wit-import",
        world: "addon",
    });

    use self::exports::ferrocad::addon_pilot::api::{
        Command, Guest, Mesh, Point, PointerEvent, ToolStep,
    };
    use self::ferrocad::addon_pilot::document;

    struct Component;

    impl Guest for Component {
        fn commands() -> Vec<Command> {
            vec![Command {
                id: "pilot".to_string(),
                label: "WIT pilot".to_string(),
                tooltip: "imported document.call".to_string(),
            }]
        }

        fn run(id: String) -> bool {
            // Prove the imported call works on the command path.
            let answer = document::call(r#"{"call":"names"}"#);
            id == "pilot" && answer.contains("\"ok\":true")
        }

        fn stage_meshes(_have: Vec<String>) -> Vec<Mesh> {
            // Prove the imported call works on the display path too.
            let _ = document::call(r#"{"call":"names"}"#);
            vec![Mesh {
                positions: vec![
                    Point { x: 0.0, y: 0.0, z: 0.0 },
                    Point { x: 1.0, y: 0.0, z: 0.0 },
                    Point { x: 0.0, y: 1.0, z: 0.0 },
                ],
                triangles: vec![0, 1, 2],
                parts: vec!["Face1".to_string()],
            }]
        }

        fn tool_event(event: PointerEvent) -> ToolStep {
            let _ = (event.kind, event.x, event.y, event.world_point);
            let _ = document::call(r#"{"call":"names"}"#);
            ToolStep {
                items: Vec::new(),
                completed: false,
            }
        }

        fn apply_interaction(request: String) -> String {
            document::call(&request)
        }
    }

    export!(Component);
}

#[cfg(not(feature = "document-import"))]
mod export_only {
    wit_bindgen::generate!({
        path: "../wit-export",
        world: "addon",
    });

    use self::exports::ferrocad::addon_pilot::api::{
        Command, Guest, Mesh, Point, PointerEvent, ToolStep,
    };

    struct Component;

    impl Guest for Component {
        fn commands() -> Vec<Command> {
            vec![Command {
                id: "pilot".to_string(),
                label: "WIT export-only pilot".to_string(),
                tooltip: "no imports".to_string(),
            }]
        }

        fn run(id: String) -> bool {
            id == "pilot"
        }

        fn stage_meshes(_have: Vec<String>) -> Vec<Mesh> {
            vec![Mesh {
                positions: vec![
                    Point { x: 0.0, y: 0.0, z: 0.0 },
                    Point { x: 1.0, y: 0.0, z: 0.0 },
                    Point { x: 0.0, y: 1.0, z: 0.0 },
                ],
                triangles: vec![0, 1, 2],
                parts: vec!["Face1".to_string()],
            }]
        }

        fn tool_event(event: PointerEvent) -> ToolStep {
            let _ = (event.kind, event.x, event.y, event.world_point);
            ToolStep {
                items: Vec::new(),
                completed: false,
            }
        }

        fn apply_interaction(_request: String) -> String {
            r#"{"ok":false,"error":"export-only pilot"}"#.to_string()
        }
    }

    export!(Component);
}
