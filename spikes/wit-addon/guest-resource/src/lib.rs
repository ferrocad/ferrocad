//! Representative export-only guest: a resource plus aggregate/string returns.
//!
//! This is the (a') experiment from the audit follow-up: does a
//! `resource`-bearing, export-only component keep the inner `$main` core module
//! import-free, or does the canonical ABI introduce realloc/post-return
//! imports on it?
//!
//! The guest is deliberately trivial; the binary is the measurement.

wit_bindgen::generate!({
    path: "../wit-export-resource",
    world: "addon",
});

use self::exports::ferrocad::addon_pilot::api::{
    Command, Guest, GuestShape, Mesh, Point, Shape as ShapeHandle,
};

struct Component;

/// The exported `resource shape` payload.
struct MyShape {
    label: String,
}

impl Guest for Component {
    type Shape = MyShape;

    fn make_shape() -> Result<ShapeHandle, String> {
        Ok(ShapeHandle::new(MyShape {
            label: "box".to_string(),
        }))
    }

    fn commands() -> Vec<Command> {
        vec![Command {
            id: "pilot".to_string(),
            label: "resource pilot".to_string(),
            tooltip: "resource + list/string exports".to_string(),
        }]
    }
}

impl GuestShape for MyShape {
    fn new(label: String) -> MyShape {
        MyShape { label }
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn mesh(&self) -> Result<Mesh, String> {
        Ok(Mesh {
            positions: vec![
                Point { x: 0.0, y: 0.0, z: 0.0 },
                Point { x: 1.0, y: 0.0, z: 0.0 },
                Point { x: 0.0, y: 1.0, z: 0.0 },
            ],
            triangles: vec![0, 1, 2],
            parts: vec!["Face1".to_string()],
        })
    }

    fn save(&self) -> Result<Vec<u8>, String> {
        Ok(self.label.as_bytes().to_vec())
    }
}

export!(Component);
