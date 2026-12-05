//! The WIT addon pilot guest.
//!
//! The world is the addon shape, not the kernel: `document.call` is the one
//! host import (the dynamic verbs stay JSON), and the exports are `commands`,
//! `run` and a `resource shape` lifecycle surface. **`stage-meshes` is
//! deliberately absent**: the binary mesh body already ships on the raw
//! boundary and the pilot is not re-litigating it.
//!
//! Build for wasm and componentize:
//!
//! ```sh
//! cargo build -p ferrocad_addon_component --target wasm32-unknown-unknown --release
//! wasm-tools component new \
//!   target/wasm32-unknown-unknown/release/ferrocad_addon_component.wasm \
//!   -o target/ferrocad_addon_component.component.wasm
//! ```
//!
//! The guest is **not** host-import-free: the componentized binary carries the
//! lowered `ferrocad:addon-component/document@0.1.0.call` import on its inner
//! core module. That is the addon shape; the gate needs the versioned allowlist,
//! not the kernel's zero-import rule.

#[cfg(all(target_arch = "wasm32", feature = "component-model"))]
mod guest {
    wit_bindgen::generate!({
        path: "wit",
        world: "addon",
    });

    use self::exports::ferrocad::addon_component::api::{
        Command, Guest, GuestShape, Shape as ShapeHandle,
    };
    use self::ferrocad::addon_component::document;

    struct Component;

    /// The exported `resource shape` payload: the entity the host passed.
    struct MyShape {
        entity: u32,
    }

    impl Guest for Component {
        type Shape = MyShape;

        fn commands() -> Vec<Command> {
            vec![Command {
                id: "component-pilot".to_string(),
                label: "WIT component pilot".to_string(),
                tooltip: "commands, run, document.call, resource lifecycle".to_string(),
            }]
        }

        fn run(id: String) -> bool {
            match id.as_str() {
                // The lifecycle test's trap: a guest panic becomes a wasm trap,
                // which the host must retire rather than leave poisoned.
                "trap" => panic!("the pilot's intentional trap"),
                "pilot" | "component-pilot" => {
                    // Prove the imported transport works on the command path.
                    let answer = document::call(r#"{"call":"names"}"#);
                    answer.contains("\"ok\":true")
                }
                _ => false,
            }
        }

        fn make_shape(entity: u32) -> ShapeHandle {
            ShapeHandle::new(MyShape { entity })
        }
    }

    impl GuestShape for MyShape {
        fn new(entity: u32) -> Self {
            MyShape { entity }
        }

        fn entity(&self) -> u32 {
            self.entity
        }
    }

    export!(Component);
}

/// The guest compiles only for a wasm target with `component-model`. A host
/// build or a default-feature build gets an empty library rather than a
/// wit-bindgen mismatch.
#[cfg(not(all(target_arch = "wasm32", feature = "component-model")))]
pub fn wasm_target_only() {}
