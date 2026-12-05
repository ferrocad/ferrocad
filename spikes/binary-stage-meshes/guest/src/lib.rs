//! A core-wasm bundle exporting both the JSON and the binary `stage_meshes`
//! hooks, over the same addon memory contract.
//!
//! The mesh is a synthetic 4,800-triangle tube: positions, normals, triangles,
//! colour and display. Both hooks build the same `Row` and cache their encoded
//! body by the `have` argument, so the second call measures the cache-hit copy
//! (which is what a real display sync pays most of the time).
//!
//! The ABI is the existing one: `ferrocad_alloc`/`ferrocad_dealloc`, and a
//! packed `len << 32 | ptr` answer.

use std::alloc::{self, Layout};
use std::sync::Mutex;

use mesh_codec::{Placement, Row};

static JSON_CACHE: Mutex<Option<(String, Vec<u8>)>> = Mutex::new(None);
static BIN_CACHE: Mutex<Option<(String, Vec<u8>)>> = Mutex::new(None);

const RING: usize = 12;
const STATIONS: usize = 200;

fn layout(length: usize) -> Layout {
    // SAFETY: every caller checks `length != 0` first; alignment 1.
    unsafe { Layout::from_size_align_unchecked(length, 1) }
}

#[no_mangle]
pub extern "C" fn ferrocad_alloc(length: usize) -> *mut u8 {
    if length == 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: non-zero layout, alignment 1.
    unsafe { alloc::alloc(layout(length)) }
}

/// # Safety
///
/// `ptr` must come from `ferrocad_alloc` with the same `length`.
#[no_mangle]
pub unsafe extern "C" fn ferrocad_dealloc(ptr: *mut u8, length: usize) {
    if !ptr.is_null() && length > 0 {
        // SAFETY: the host passes back a buffer it allocated through the same ABI.
        unsafe { alloc::dealloc(ptr, layout(length)) };
    }
}

fn read(ptr: *const u8, length: usize) -> String {
    if ptr.is_null() || length == 0 {
        return String::new();
    }
    // SAFETY: the host wrote `length` bytes at `ptr` for this call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, length) };
    String::from_utf8_lossy(bytes).into_owned()
}

fn respond(bytes: Vec<u8>) -> u64 {
    let length = bytes.len();
    let ptr = ferrocad_alloc(length);
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: `ptr` is `length` freshly allocated bytes; the source is the vec.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, length) };
    ((length as u64) << 32) | (ptr as u32 as u64)
}

/// The same rows both hooks encode.
fn rows() -> Vec<Row> {
    let mut positions = Vec::with_capacity((STATIONS + 1) * RING);
    let mut normals = Vec::with_capacity((STATIONS + 1) * RING);
    let mut triangles = Vec::with_capacity(STATIONS * RING * 6);

    for station in 0..=STATIONS {
        let t = station as f32 / STATIONS as f32;
        let angle = t * std::f32::consts::TAU * 8.0;
        let centre = [20.0 * angle.cos(), 20.0 * angle.sin(), 40.0 * t];
        for point in 0..RING {
            let theta = std::f32::consts::TAU * point as f32 / RING as f32;
            let (sin, cos) = theta.sin_cos();
            positions.push([centre[0] + 2.0 * cos, centre[1] + 2.0 * sin, centre[2]]);
            normals.push([cos, sin, 0.0]);
        }
    }

    for station in 0..STATIONS {
        for point in 0..RING {
            let next = (point + 1) % RING;
            let at = |station: usize, point: usize| (station * RING + point) as u32;
            let (a, b) = (at(station, point), at(station, next));
            let (c, d) = (at(station + 1, next), at(station + 1, point));
            triangles.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }

    vec![Row {
        entity: 7,
        object: "Spring".to_string(),
        label: "Spring".to_string(),
        positions,
        normals,
        triangles,
        color: Some([0.35, 0.55, 0.85, 1.0]),
        display: Some("shaded".to_string()),
        placement: None::<Placement>,
        ..Row::default()
    }]
}

/// # Safety
///
/// `ptr..ptr + length` must be a valid buffer in this module's memory.
#[no_mangle]
pub unsafe extern "C" fn ferrocad_stage_meshes_json(ptr: *const u8, length: usize) -> u64 {
    let have = read(ptr, length);
    let mut cache = JSON_CACHE.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((key, body)) = cache.as_ref() {
        if key == &have {
            return respond(body.clone());
        }
    }
    let body = serde_json::to_vec(&rows()).unwrap_or_default();
    *cache = Some((have, body.clone()));
    respond(body)
}

/// # Safety
///
/// `ptr..ptr + length` must be a valid buffer in this module's memory.
#[no_mangle]
pub unsafe extern "C" fn ferrocad_stage_meshes_bin(ptr: *const u8, length: usize) -> u64 {
    let have = read(ptr, length);
    let mut cache = BIN_CACHE.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((key, body)) = cache.as_ref() {
        if key == &have {
            return respond(body.clone());
        }
    }
    let body = mesh_codec::encode(&rows());
    *cache = Some((have, body.clone()));
    respond(body)
}
