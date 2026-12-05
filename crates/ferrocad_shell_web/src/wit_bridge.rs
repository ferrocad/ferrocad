//! The browser's WIT geometry lane, on the main thread.
//!
//! The `ferrocad:geometry` component is transpiled by jco into a synchronous ES
//! module; the page installs it as `globalThis.__ferrocadWit` (see
//! `www/kernel-wit/wit-bridge.js`) and this backend calls it through wasm-bindgen.
//! The component's exports are synchronous, so no worker or `SharedArrayBuffer`
//! hop is needed — and the shell already runs geometry on the main thread, so a
//! worker would block on a spin with no UI benefit.
//!
//! Only the ops the WIT world wires are overridden; every other method keeps the
//! trait's `UnsupportedOperation` default, exactly as the desktop
//! `WasmGeometryHost` does (the same 28/129 conformance floor).
#![cfg(target_family = "wasm")]

use std::sync::Arc;

use ferrocad_geom::{
    Capabilities, ElementKind, ElementRef, GeomError, GeometryBackend, History, MassProperties,
    OpResult, PrincipalProperties, Shape, Tessellation, TessellationOptions, decode_tessellation,
};
use ferrocad_types::{Matrix4, Placement, Vector3};
use wasm_bindgen::prelude::*;

/// The page-installed bridge (`www/kernel-wit/wit-bridge.js`).
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = capabilities, catch)]
    fn js_capabilities() -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = makeBox, catch)]
    fn js_make_box(dx: f64, dy: f64, dz: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = loadShape, catch)]
    fn js_load_shape(bytes: js_sys::Uint8Array) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = drop, catch)]
    fn js_drop(id: i32) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = elements, catch)]
    fn js_elements(id: i32, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = resolve, catch)]
    fn js_resolve(id: i32, name: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = subShapes, catch)]
    fn js_sub_shapes(id: i32, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isDegenerate, catch)]
    fn js_is_degenerate(id: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fillet, catch)]
    fn js_fillet(id: i32, edges: &str, radius: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = fuse, catch)]
    fn js_fuse(id: i32, other: i32, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = cut, catch)]
    fn js_cut(id: i32, other: i32, tolerance: f64) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = place, catch)]
    fn js_place(id: i32, placement: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = moved, catch)]
    fn js_moved(id: i32, placement: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = transformGeometry, catch)]
    fn js_transform_geometry(id: i32, matrix: &str) -> Result<i32, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = bounds, catch)]
    fn js_bounds(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = massProperties, catch)]
    fn js_mass_properties(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = shapeTolerance, catch)]
    fn js_shape_tolerance(id: i32) -> Result<f64, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = shapeHash, catch)]
    fn js_shape_hash(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = isValid, catch)]
    fn js_is_valid(id: i32) -> Result<bool, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = elementKind, catch)]
    fn js_element_kind(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = countSubShapes, catch)]
    fn js_count_sub_shapes(id: i32, kind: &str) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = staticMoments, catch)]
    fn js_static_moments(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = inertiaMatrix, catch)]
    fn js_inertia_matrix(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = principalProperties, catch)]
    fn js_principal_properties(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = shapeType, catch)]
    fn js_shape_type(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = orientation, catch)]
    fn js_orientation(id: i32) -> Result<String, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = tessellateBinary, catch)]
    fn js_tessellate_binary(id: i32, options: &str) -> Result<js_sys::Uint8Array, JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "__ferrocadWit"], js_name = saveShape, catch)]
    fn js_save_shape(id: i32) -> Result<js_sys::Uint8Array, JsValue>;
}

/// The browser's WIT kernel, behind the shared `GeometryBackend` seam.
pub struct WitBridgeBackend {
    capabilities: Capabilities,
}

impl WitBridgeBackend {
    /// Attach to the page's bridge. Fails (so the caller falls back to linked
    /// OCCT) when the page did not install one.
    pub fn new() -> Result<Self, String> {
        if !installed() {
            return Err(
                "the WIT bridge is not installed (globalThis.__ferrocadWit)".to_string(),
            );
        }
        let ops = js_capabilities().map_err(describe)?;
        Ok(Self {
            capabilities: decode_capabilities(&ops),
        })
    }
}

fn installed() -> bool {
    js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("__ferrocadWit"))
        .map(|value| !value.is_undefined() && !value.is_null())
        .unwrap_or(false)
}

/// The guest payload behind a `ferrocad_geom::Shape`.
#[derive(Clone)]
struct BrowserShape {
    id: i32,
    /// Released when the last clone of the handle goes away.
    _guard: Arc<DropGuard>,
}

struct DropGuard(i32);

impl Drop for DropGuard {
    fn drop(&mut self) {
        let _ = js_drop(self.0);
    }
}

fn make_shape(id: i32) -> Shape {
    Shape::new(BrowserShape {
        id,
        _guard: Arc::new(DropGuard(id)),
    })
}

fn shape_id(shape: &Shape) -> Result<i32, GeomError> {
    shape
        .downcast_ref::<BrowserShape>()
        .map(|shape| shape.id)
        .ok_or_else(|| fail("foreign shape handle"))
}

#[derive(Debug)]
struct BridgeError(String);

impl std::fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for BridgeError {}

fn fail(message: impl Into<String>) -> GeomError {
    Box::new(BridgeError(message.into()))
}

fn describe(error: JsValue) -> String {
    error
        .as_string()
        .unwrap_or_else(|| format!("{error:?}"))
}

fn bridge(error: JsValue) -> GeomError {
    fail(describe(error))
}

fn num(value: &serde_json::Value, key: &str) -> f64 {
    value.get(key).and_then(|value| value.as_f64()).unwrap_or(0.0)
}

fn vec3(value: &serde_json::Value) -> Vector3 {
    Vector3::new(num(value, "x"), num(value, "y"), num(value, "z"))
}

fn placement_json(placement: &Placement) -> String {
    let raw_axis = placement
        .rotation
        .raw_axis
        .map(|axis| serde_json::json!({ "x": axis.x, "y": axis.y, "z": axis.z }));
    serde_json::json!({
        "base": {
            "x": placement.base.x,
            "y": placement.base.y,
            "z": placement.base.z,
        },
        "rotation": {
            "q": placement.rotation.q,
            "rawAxis": raw_axis,
        },
    })
    .to_string()
}

fn options_json(options: &TessellationOptions) -> String {
    serde_json::json!({
        "linear": options.linear_deflection,
        "angular": options.angular_deflection,
        "relative": options.relative,
    })
    .to_string()
}

fn floats(value: &serde_json::Value) -> Option<Vec<f64>> {
    Some(value.as_array()?.iter().filter_map(|v| v.as_f64()).collect())
}

fn static_shape_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "Compound" => "Compound",
        "CompSolid" => "CompSolid",
        "Solid" => "Solid",
        "Shell" => "Shell",
        "Face" => "Face",
        "Wire" => "Wire",
        "Edge" => "Edge",
        "Vertex" => "Vertex",
        "Shape" => "Shape",
        _ => return None,
    })
}

fn static_orientation(name: &str) -> Option<&'static str> {
    Some(match name {
        "Forward" => "Forward",
        "Reversed" => "Reversed",
        "Internal" => "Internal",
        "External" => "External",
        _ => return None,
    })
}

fn element_kind_name(kind: ElementKind) -> &'static str {
    match kind {
        ElementKind::Solid => "solid",
        ElementKind::Shell => "shell",
        ElementKind::Face => "face",
        ElementKind::Wire => "wire",
        ElementKind::Edge => "edge",
        ElementKind::Vertex => "vertex",
    }
}

fn element_kind_from(name: &str) -> Option<ElementKind> {
    Some(match name {
        "solid" => ElementKind::Solid,
        "shell" => ElementKind::Shell,
        "face" => ElementKind::Face,
        "wire" => ElementKind::Wire,
        "edge" => ElementKind::Edge,
        "vertex" => ElementKind::Vertex,
        _ => return None,
    })
}

/// Map the guest's advertised ops to bits, keeping only what the WIT world
/// exposes (so `chamfer` never leaks through, as on the desktop host).
fn decode_capabilities(json: &str) -> Capabilities {
    let ops: Vec<String> = serde_json::from_str(json).unwrap_or_default();
    let mut capabilities = Capabilities::empty();
    for op in ops {
        capabilities = capabilities.union(match op.as_str() {
            "booleans" => Capabilities::BOOLEANS,
            "fillet" => Capabilities::FILLET,
            "tessellation" => Capabilities::TESSELLATION,
            "topology" => Capabilities::TOPOLOGY,
            _ => Capabilities::empty(),
        });
    }
    capabilities
}

impl GeometryBackend for WitBridgeBackend {
    fn make_box(&self, length: f64, width: f64, height: f64) -> Result<Shape, GeomError> {
        js_make_box(length, width, height)
            .map(make_shape)
            .map_err(bridge)
    }

    fn load_shape(&self, bytes: &[u8]) -> Option<Shape> {
        js_load_shape(js_sys::Uint8Array::from(bytes))
            .ok()
            .filter(|id| *id >= 0)
            .map(make_shape)
    }

    fn save_shape(&self, shape: &Shape) -> Vec<u8> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        js_save_shape(id)
            .map(|bytes| bytes.to_vec())
            .unwrap_or_default()
    }

    fn fillet(
        &self,
        shape: &Shape,
        edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, GeomError> {
        let names: Vec<&str> = edges.iter().map(|edge| edge.name.as_str()).collect();
        let json = serde_json::to_string(&names).map_err(|error| fail(error.to_string()))?;
        let id = js_fillet(shape_id(shape)?, &json, radius).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn fuse(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let id = js_fuse(shape_id(a)?, shape_id(b)?, tolerance).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn cut(&self, a: &Shape, b: &Shape, tolerance: f64) -> Result<OpResult, GeomError> {
        let id = js_cut(shape_id(a)?, shape_id(b)?, tolerance).map_err(bridge)?;
        Ok(OpResult::new(make_shape(id), History::default()))
    }

    fn place(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        js_place(shape_id(shape)?, &placement_json(placement))
            .map(make_shape)
            .map_err(bridge)
    }

    fn moved(&self, shape: &Shape, placement: &Placement) -> Result<Shape, GeomError> {
        js_moved(shape_id(shape)?, &placement_json(placement))
            .map(make_shape)
            .map_err(bridge)
    }

    fn transform_geometry(
        &self,
        shape: &Shape,
        matrix: &Matrix4,
        _copy: bool,
    ) -> Result<Shape, GeomError> {
        let json = serde_json::json!({ "m": matrix.m }).to_string();
        js_transform_geometry(shape_id(shape)?, &json)
            .map(make_shape)
            .map_err(bridge)
    }

    fn bounds(&self, shape: &Shape) -> Option<(Vector3, Vector3)> {
        let id = shape_id(shape).ok()?;
        let json = js_bounds(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        Some((vec3(value.get("min")?), vec3(value.get("max")?)))
    }

    fn mass_properties(&self, shape: &Shape) -> Option<MassProperties> {
        let id = shape_id(shape).ok()?;
        let json = js_mass_properties(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        Some(MassProperties {
            length: num(&value, "length"),
            area: num(&value, "area"),
            volume: num(&value, "volume"),
            center_of_mass: vec3(value.get("center")?),
        })
    }

    fn static_moments(&self, shape: &Shape) -> Option<[f64; 3]> {
        let id = shape_id(shape).ok()?;
        let json = js_static_moments(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        Some([num(&value, "x"), num(&value, "y"), num(&value, "z")])
    }

    fn inertia_matrix(&self, shape: &Shape) -> Option<Matrix4> {
        let id = shape_id(shape).ok()?;
        let json = js_inertia_matrix(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        let m: [f64; 16] = floats(value.get("m")?)?.try_into().ok()?;
        Some(Matrix4::from_values(m))
    }

    fn principal_properties(&self, shape: &Shape) -> Option<PrincipalProperties> {
        let id = shape_id(shape).ok()?;
        let json = js_principal_properties(id).ok()?;
        if json.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&json).ok()?;
        let moments = floats(value.get("moments")?)?;
        let gyration = floats(value.get("radiusOfGyration")?)?;
        let axes = value.get("axes")?.as_array()?;
        if moments.len() != 3 || gyration.len() != 3 || axes.len() != 3 {
            return None;
        }
        Some(PrincipalProperties {
            symmetry_axis: value.get("symmetryAxis")?.as_bool()?,
            symmetry_point: value.get("symmetryPoint")?.as_bool()?,
            moments: (moments[0], moments[1], moments[2]),
            axes: (vec3(&axes[0]), vec3(&axes[1]), vec3(&axes[2])),
            radius_of_gyration: (gyration[0], gyration[1], gyration[2]),
        })
    }

    fn shape_type(&self, shape: &Shape) -> Option<&'static str> {
        let id = shape_id(shape).ok()?;
        let name = js_shape_type(id).ok()?;
        static_shape_type(&name)
    }

    fn orientation(&self, shape: &Shape) -> Option<&'static str> {
        let id = shape_id(shape).ok()?;
        let name = js_orientation(id).ok()?;
        static_orientation(&name)
    }

    fn shape_tolerance(&self, shape: &Shape) -> Result<f64, GeomError> {
        js_shape_tolerance(shape_id(shape)?).map_err(bridge)
    }

    fn shape_hash(&self, shape: &Shape) -> Result<u64, GeomError> {
        let text = js_shape_hash(shape_id(shape)?).map_err(bridge)?;
        text.parse().map_err(|error: std::num::ParseIntError| fail(error.to_string()))
    }

    fn is_valid(&self, shape: &Shape) -> bool {
        shape_id(shape)
            .ok()
            .and_then(|id| js_is_valid(id).ok())
            .unwrap_or(false)
    }

    fn element_kind(&self, shape: &Shape) -> Option<ElementKind> {
        let id = shape_id(shape).ok()?;
        let name = js_element_kind(id).ok()?;
        element_kind_from(&name)
    }

    fn count_sub_shapes(&self, shape: &Shape, kind: &str) -> Result<usize, GeomError> {
        let text = js_count_sub_shapes(shape_id(shape)?, kind).map_err(bridge)?;
        text.parse().map_err(|error: std::num::ParseIntError| fail(error.to_string()))
    }

    fn tessellate(
        &self,
        shape: &Shape,
        options: &TessellationOptions,
    ) -> Result<Tessellation, GeomError> {
        let bytes = js_tessellate_binary(shape_id(shape)?, &options_json(options)).map_err(bridge)?;
        decode_tessellation(&bytes.to_vec()).map_err(|error| Box::new(error) as GeomError)
    }

    fn elements(&self, shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        let Ok(json) = js_elements(id, element_kind_name(kind)) else {
            return Vec::new();
        };
        let entries: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap_or_default();
        entries
            .into_iter()
            .filter_map(|entry| {
                Some(ElementRef {
                    shape: make_shape(entry.get("id")?.as_i64()? as i32),
                    name: entry.get("name")?.as_str()?.to_string(),
                })
            })
            .collect()
    }

    fn resolve(&self, shape: &Shape, name: &str) -> Option<Shape> {
        let id = shape_id(shape).ok()?;
        let child = js_resolve(id, name).ok()?;
        (child >= 0).then(|| make_shape(child))
    }

    fn is_degenerate(&self, edge: &Shape) -> Result<bool, GeomError> {
        js_is_degenerate(shape_id(edge)?).map_err(bridge)
    }

    fn sub_shapes_of_type(&self, shape: &Shape, kind: &str) -> Vec<Shape> {
        let Ok(id) = shape_id(shape) else {
            return Vec::new();
        };
        let Ok(json) = js_sub_shapes(id, kind) else {
            return Vec::new();
        };
        let ids: Vec<i32> = serde_json::from_str(&json).unwrap_or_default();
        ids.into_iter().map(make_shape).collect()
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }
}
