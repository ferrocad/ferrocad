//! The echo fixture guest. No geometry: it exists to exercise the host's
//! resource lifecycle and trap handling quickly.

wit_bindgen::generate!({
    path: "../wit",
    world: "echo",
});

use std::sync::atomic::{AtomicU32, Ordering};

use self::exports::ferrocad::occt_echo::kernel::{
    Guest, GuestShape, Shape as ShapeHandle, ShapeBorrow,
};

struct Component;

/// Live handles in this instance. Decremented by the guest destructor, so the
/// host can prove `resource_drop` reached the guest.
static LIVE: AtomicU32 = AtomicU32::new(0);

struct EchoShape {
    id: u32,
}

impl Drop for EchoShape {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

impl GuestShape for EchoShape {}

impl Guest for Component {
    type Shape = EchoShape;

    fn make_shape(id: u32) -> Result<ShapeHandle, String> {
        LIVE.fetch_add(1, Ordering::Relaxed);
        Ok(ShapeHandle::new(EchoShape { id }))
    }

    fn shape_id(shape: ShapeBorrow<'_>) -> u32 {
        shape.get::<EchoShape>().id
    }

    fn live_count() -> u32 {
        LIVE.load(Ordering::Relaxed)
    }

    fn trap() {
        panic!("echo fixture trap");
    }
}

export!(Component);
