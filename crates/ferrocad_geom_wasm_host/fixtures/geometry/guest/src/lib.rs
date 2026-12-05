//! The fast geometry fixture guest.
//!
//! It implements the canonical `ferrocad:geometry` world with fake shapes: no
//! OCCT, no real geometry, just enough behaviour to exercise the generic host's
//! trait wiring, capability masking, cheap queries, fanout and unsupported-op
//! defaults in milliseconds.
//!
//! The fixture's `make_box(dx, …)` treats `dx` as the number of faces, so the
//! fanout bench can sweep cardinalities without a second WIT. Edges stay at one
//! so the existing contract tests are unaffected.

wit_bindgen::generate!({
    path: "../../../../ferrocad_geom_wit/wit",
    world: "geometry-kernel",
});

use std::sync::atomic::{AtomicU32, Ordering};

use ferrocad_geom::{Tessellation, encode_tessellation};

use self::exports::ferrocad::geometry::backend::{
    Guest, GuestShape, Shape as ShapeHandle, ShapeBorrow,
};
use self::exports::ferrocad::geometry::types::{
    Bounds, CapabilitySet, ElementKind, Error, InvalidError, InvalidReason, MassProperties, Mat4x4,
    Orientation, Placement, PrincipalProperties as WitPrincipalProperties, ShapeType,
    TessellationOptions, Vec3,
};

struct Component;

static NEXT: AtomicU32 = AtomicU32::new(1);
/// Live fake shapes in this instance. The destructor decrements it, so the host
/// can prove `resource_drop` ran (the count is appended to `save_shape`).
static LIVE: AtomicU32 = AtomicU32::new(0);

struct FakeShape {
    id: u32,
    faces: u32,
}

impl Drop for FakeShape {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn new_shape(faces: u32) -> ShapeHandle {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    LIVE.fetch_add(1, Ordering::Relaxed);
    ShapeHandle::new(FakeShape { id, faces })
}

fn invalid(message: &str) -> Error {
    Error::Invalid(InvalidError {
        reason: InvalidReason::Other,
        message: message.to_string(),
    })
}

fn face_name(index: u32) -> String {
    format!("Face{index}")
}

fn face_index(name: &str) -> Option<u32> {
    name.strip_prefix("Face")?.parse().ok()
}

impl Guest for Component {
    type Shape = FakeShape;

    fn make_box(dx: f64, _dy: f64, _dz: f64) -> Result<ShapeHandle, Error> {
        if dx == 999.0 {
            // A bounded spin for the cancel test: long enough for the host's
            // epoch deadline to interrupt it, short enough that a broken cancel
            // fails the assertion instead of hanging.
            let mut spin = 0u64;
            for _ in 0..5_000_000_000u64 {
                spin = std::hint::black_box(spin.wrapping_add(1));
            }
            let _ = spin;
        }
        Ok(new_shape(dx.max(0.0) as u32))
    }

    fn load_shape(data: Vec<u8>) -> Result<ShapeHandle, Error> {
        if data.as_slice() == [0xffu8] {
            panic!("fixture trap");
        }
        if data.as_slice() == [1u8, 2, 3] {
            Ok(new_shape(0))
        } else {
            Err(invalid("the fixture only accepts its own save bytes"))
        }
    }

    fn capabilities() -> CapabilitySet {
        CapabilitySet {
            supported_ops: ["booleans", "fillet", "chamfer", "tessellation", "topology"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        }
    }
}

impl GuestShape for FakeShape {
    fn elements(&self, kind: ElementKind) -> Result<Vec<String>, Error> {
        Ok(match kind {
            ElementKind::Edge => vec!["Edge1".to_string()],
            ElementKind::Face => (1..=self.faces).map(face_name).collect(),
            _ => Vec::new(),
        })
    }

    fn sub_shapes(&self, kind: ElementKind) -> Result<Vec<ShapeHandle>, Error> {
        Ok(match kind {
            ElementKind::Edge => vec![new_shape(0)],
            ElementKind::Face => (0..self.faces).map(|_| new_shape(0)).collect(),
            _ => Vec::new(),
        })
    }

    fn resolve(&self, name: String) -> Result<Option<ShapeHandle>, Error> {
        let known = name == "Edge1"
            || face_index(&name).is_some_and(|index| index >= 1 && index <= self.faces);
        Ok(known.then(|| new_shape(0)))
    }

    fn is_edge_degenerate(&self, _edge: String) -> Result<bool, Error> {
        Ok(false)
    }

    fn fillet(&self, _edges: Vec<String>, _radius: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn fuse(&self, _other: ShapeBorrow<'_>, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn cut(&self, _other: ShapeBorrow<'_>, _tolerance: f64) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn place(&self, _placement: Placement) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn moved(&self, _placement: Placement) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn transform_geometry(&self, _matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        Ok(new_shape(0))
    }

    fn bounds(&self) -> Result<Option<Bounds>, Error> {
        Ok(Some(Bounds {
            min: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            max: Vec3 {
                x: 2.0,
                y: 3.0,
                z: 4.0,
            },
        }))
    }

    fn mass_properties(&self) -> Result<Option<MassProperties>, Error> {
        Ok(Some(MassProperties {
            volume: 24.0,
            area: 52.0,
            length: 0.0,
            center: Vec3 {
                x: 1.0,
                y: 1.5,
                z: 2.0,
            },
        }))
    }

    fn shape_tolerance(&self) -> Result<f64, Error> {
        Ok(1.0e-7)
    }

    // BEGIN GENERATED: fixture-shape (tools/gen_geometry_wit.py)
    fn static_moments(&self) -> Result<Option<Vec3>, Error> {
        Ok(None)
    }

    fn inertia_matrix(&self) -> Result<Option<Mat4x4>, Error> {
        Ok(None)
    }

    fn principal_properties(&self) -> Result<Option<WitPrincipalProperties>, Error> {
        Ok(None)
    }

    fn shape_type(&self) -> Option<ShapeType> {
        None
    }

    fn orientation(&self) -> Option<Orientation> {
        None
    }
    // END GENERATED: fixture-shape

    fn shape_hash(&self) -> Result<u64, Error> {
        Ok(u64::from(self.id))
    }

    fn is_valid(&self) -> bool {
        true
    }

    fn element_kind(&self) -> Option<ElementKind> {
        Some(ElementKind::Solid)
    }

    fn count_sub_shapes(&self, kind: String) -> Result<u64, Error> {
        Ok(u64::from(match kind.as_str() {
            "Edge" => 1,
            "Face" => self.faces,
            _ => 0,
        }))
    }

    fn tessellate_binary(&self, _options: TessellationOptions) -> Result<Vec<u8>, Error> {
        let mesh = Tessellation {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![0, 1, 2],
            triangle_parts: vec![0],
            parts: vec!["Face1".to_string()],
            ..Tessellation::default()
        };
        Ok(encode_tessellation(&mesh))
    }

    fn save_shape(&self) -> Result<Vec<u8>, Error> {
        // `[1, 2, 3]` is the fixture's opaque payload; the fourth byte is the
        // live-shape count, so a test can observe the guest destructor.
        Ok(vec![
            1,
            2,
            3,
            LIVE.load(Ordering::Relaxed).min(u32::from(u8::MAX)) as u8,
        ])
    }
}

export!(Component);
