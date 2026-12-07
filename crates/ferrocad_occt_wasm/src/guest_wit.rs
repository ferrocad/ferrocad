//! The WIT kernel guest: `wit/bench.wit` implemented over [`crate::kernel_abi`].
//!
//! This is the bench's guest, not the shipped product boundary. Each WIT export
//! calls the same `dispatch` arm the raw `invoke` ABI calls, so both columns run
//! the OCCT code and the existing wire codec once; the measured delta is the
//! transport (alloc/dealloc + linear-memory copy vs canonical ABI lifting and
//! lowering), not a codec-free path.
//!
//! `resource shape` releases its arena slot on drop. The addon pilot keeps its
//! resources for the instance lifetime; the kernel's `drop_shape` semantics
//! require real release, so this guest diverges deliberately.

use std::sync::Once;

use abi::{WireDecode, WireEncode};
use ferrocad_occt_wasm_abi as abi;

wit_bindgen::generate!({
    path: "wit",
    world: "bench",
});

use self::exports::ferrocad::occt_bench::kernel::{
    Guest, GuestShape, Shape as ShapeHandle, ShapeBorrow,
};

struct Component;

/// The exported `resource shape` payload: an id into the kernel arena.
struct ShapeResource {
    id: u32,
}

impl Drop for ShapeResource {
    fn drop(&mut self) {
        crate::kernel_abi::drop_shape(self.id);
    }
}

impl GuestShape for ShapeResource {}

static INIT: Once = Once::new();

/// OCCT's C++ constructors must run before the first geometry call. A component
/// does not run the core module's initialisers for us, so the guest does it once.
fn ensure_initialised() {
    // `occt_init` is `extern "C"`; wrap it so `Once` sees `FnOnce()`.
    INIT.call_once(|| crate::occt_init());
}

/// Run one dispatch arm and unwrap the status framing.
fn call(op: abi::Op, request: Vec<u8>) -> Result<Vec<u8>, String> {
    let response = crate::kernel_abi::dispatch(op.code(), &request);
    match response.split_first() {
        Some((&abi::STATUS_OK, body)) => Ok(body.to_vec()),
        Some((&abi::STATUS_ERROR, message)) => Err(String::from_utf8_lossy(message).into_owned()),
        Some((&abi::STATUS_TYPED_ERROR, body)) => {
            let (_, _, message) =
                abi::decode_typed_error(body).map_err(|error| error.to_string())?;
            Err(message.to_string())
        }
        Some((&abi::STATUS_UNSUPPORTED, _)) => {
            Err(format!("the kernel does not support {}", op.name()))
        }
        _ => Err("empty kernel response".to_string()),
    }
}

/// Decode a `ShapeId` body into an exported handle.
fn shape_from(body: &[u8]) -> Result<ShapeHandle, String> {
    let id = abi::ShapeId::decode(body).map_err(|error| error.to_string())?;
    Ok(ShapeHandle::new(ShapeResource { id: id.id }))
}

impl Guest for Component {
    type Shape = ShapeResource;

    fn make_box(length: f64, width: f64, height: f64) -> Result<ShapeHandle, String> {
        ensure_initialised();
        let body = call(
            abi::Op::MakeBox,
            abi::MakeBoxRequest {
                length,
                width,
                height,
            }
            .encode(),
        )?;
        shape_from(&body)
    }

    fn fillet(
        shape: ShapeBorrow<'_>,
        edges: Vec<String>,
        radius: f64,
    ) -> Result<ShapeHandle, String> {
        ensure_initialised();
        let shape = shape.get::<ShapeResource>();
        let body = call(
            abi::Op::Fillet,
            abi::FilletRequest {
                shape: shape.id,
                edges,
                radius,
            }
            .encode(),
        )?;
        shape_from(&body)
    }

    fn fuse(a: ShapeBorrow<'_>, b: ShapeBorrow<'_>, tolerance: f64) -> Result<ShapeHandle, String> {
        ensure_initialised();
        let a = a.get::<ShapeResource>();
        let b = b.get::<ShapeResource>();
        let body = call(
            abi::Op::Fuse,
            abi::BinaryRequest {
                a: a.id,
                b: b.id,
                tolerance,
            }
            .encode(),
        )?;
        shape_from(&body)
    }

    fn tessellate(
        shape: ShapeBorrow<'_>,
        linear: f64,
        angular: f64,
        relative: bool,
    ) -> Result<Vec<u8>, String> {
        ensure_initialised();
        let shape = shape.get::<ShapeResource>();
        call(
            abi::Op::Tessellate,
            abi::TessellateRequest {
                shape: shape.id,
                linear: Some(linear),
                angular,
                relative,
            }
            .encode(),
        )
    }

    fn save_shape(shape: ShapeBorrow<'_>) -> Result<Vec<u8>, String> {
        ensure_initialised();
        let shape = shape.get::<ShapeResource>();
        call(abi::Op::SaveShape, abi::ShapeId { id: shape.id }.encode())
    }
}

export!(Component);
