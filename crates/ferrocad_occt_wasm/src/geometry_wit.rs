//! The product-shaped geometry WIT guest (Slice 1), over the typed OCCT backend.
//!
//! Unlike the bench guest (`guest_wit.rs`), this calls `OcctBackend` directly
//! rather than `dispatch`. A product WIT boundary should not re-encode requests
//! through the internal wire codec, and it needs the real `GeomError` so it can
//! map `FailureKind`/`InvalidReason` onto the WIT `error` variant. The arena
//! helpers (`insert`, `get`, `drop_shape`) are shared with `kernel_abi`.
//!
//! `tessellate-binary` returns the kernel's `encode_tessellation` body (with
//! part topology), not the addon `stage_meshes` FCMB `Row` codec: stage rows are
//! a host display structure, not kernel geometry.

use std::sync::Once;

use ferrocad_geom::{
    ElementKind as GeomElementKind, FailureKind, GeometryBackend,
    InvalidReason as GeomInvalidReason, TessellationOptions as GeomTessellationOptions,
    UnsupportedOperation,
};
use ferrocad_occt::{OcctBackend, OcctError};
use ferrocad_occt_wasm_abi as abi;
use ferrocad_occt_wasm_abi::WireEncode;
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};

wit_bindgen::generate!({
    path: "../ferrocad_geom_wit/wit",
    world: "geometry-kernel",
});

use self::exports::ferrocad::geometry::backend::{
    Guest, GuestShape, Shape as ShapeHandle, ShapeBorrow,
};
use self::exports::ferrocad::geometry::types::{
    Bounds, CapabilitySet, ElementKind as WitElementKind, Error, InvalidError,
    InvalidReason as WitInvalidReason, KernelError, MassProperties, Mat4x4, Orientation,
    Placement as WitPlacement, PrincipalProperties as WitPrincipalProperties, ShapeType,
    TessellationOptions as WitTessellationOptions, Vec3,
};

struct Component;

/// The exported `resource shape` payload: an id into the kernel arena.
struct ShapeRecord {
    id: u32,
}

impl Drop for ShapeRecord {
    fn drop(&mut self) {
        crate::kernel_abi::drop_shape(self.id);
    }
}

static INIT: Once = Once::new();

fn ensure_initialised() {
    INIT.call_once(|| crate::occt_init());
}

fn backend() -> OcctBackend {
    OcctBackend::new()
}

fn arena_get(id: u32) -> Result<ferrocad_geom::Shape, Error> {
    crate::kernel_abi::get(id).map_err(|_| {
        Error::Invalid(InvalidError {
            reason: WitInvalidReason::UnresolvableElement,
            message: "unknown shape handle".to_string(),
        })
    })
}

fn arena_insert(shape: ferrocad_geom::Shape) -> ShapeHandle {
    ShapeHandle::new(ShapeRecord {
        id: crate::kernel_abi::insert(shape),
    })
}

fn reason_to_wit(reason: GeomInvalidReason) -> WitInvalidReason {
    match reason {
        GeomInvalidReason::NonPositiveValue => WitInvalidReason::NonPositiveValue,
        GeomInvalidReason::EmptySelection => WitInvalidReason::EmptySelection,
        GeomInvalidReason::NullShape => WitInvalidReason::NullShape,
        GeomInvalidReason::EdgeNotOnShape => WitInvalidReason::EdgeNotOnShape,
        GeomInvalidReason::UnresolvableElement => WitInvalidReason::UnresolvableElement,
        GeomInvalidReason::DegenerateProfile => WitInvalidReason::DegenerateProfile,
        GeomInvalidReason::Other(_) => WitInvalidReason::Other,
    }
}

/// Map a kernel error onto the WIT error variant.
///
/// `UnsupportedOperation` and `OcctError::NotDone` are checked before
/// `FailureKind`, because the trait's classification folds both into `Kernel`.
fn error_to_wit(error: ferrocad_geom::GeomError) -> Error {
    if let Some(unsupported) = error.downcast_ref::<UnsupportedOperation>() {
        return Error::Unsupported(unsupported.0.to_string());
    }
    if let Some(OcctError::NotDone { operation }) = error.downcast_ref::<OcctError>() {
        return Error::NotDone((*operation).to_string());
    }
    match backend().classify(&error) {
        FailureKind::Invalid { reason, message } => Error::Invalid(InvalidError {
            reason: reason_to_wit(reason),
            message,
        }),
        FailureKind::Kernel { operation, message } => Error::Kernel(KernelError {
            operation: operation.to_string(),
            message,
        }),
    }
}

fn invalid(reason: WitInvalidReason, message: &str) -> Error {
    Error::Invalid(InvalidError {
        reason,
        message: message.to_string(),
    })
}

fn to_vector(v: Vector3) -> Vec3 {
    Vec3 {
        x: v.x,
        y: v.y,
        z: v.z,
    }
}

fn vec3_from_array([x, y, z]: [f64; 3]) -> Vec3 {
    Vec3 { x, y, z }
}

fn mat4_to_wit(matrix: &Matrix4) -> Mat4x4 {
    Mat4x4 {
        m: matrix.m.to_vec(),
    }
}

fn principal_to_wit(properties: &ferrocad_geom::PrincipalProperties) -> WitPrincipalProperties {
    WitPrincipalProperties {
        symmetry_axis: properties.symmetry_axis,
        symmetry_point: properties.symmetry_point,
        moments: vec![
            properties.moments.0,
            properties.moments.1,
            properties.moments.2,
        ],
        axes: vec![
            to_vector(properties.axes.0),
            to_vector(properties.axes.1),
            to_vector(properties.axes.2),
        ],
        radius_of_gyration: vec![
            properties.radius_of_gyration.0,
            properties.radius_of_gyration.1,
            properties.radius_of_gyration.2,
        ],
    }
}

fn to_wit_vec3(v: Vec3) -> Vector3 {
    Vector3::new(v.x, v.y, v.z)
}

fn to_placement(placement: WitPlacement) -> Result<Placement, Error> {
    let q: [f64; 4] = placement.rotation.q.try_into().map_err(|_| {
        invalid(
            WitInvalidReason::Other,
            "rotation quaternion must be 4 values",
        )
    })?;
    Ok(Placement {
        base: to_wit_vec3(placement.base),
        rotation: Rotation {
            q,
            raw_axis: placement.rotation.raw_axis.map(to_wit_vec3),
        },
    })
}

fn to_element_kind(kind: WitElementKind) -> GeomElementKind {
    match kind {
        WitElementKind::Solid => GeomElementKind::Solid,
        WitElementKind::Shell => GeomElementKind::Shell,
        WitElementKind::Face => GeomElementKind::Face,
        WitElementKind::Wire => GeomElementKind::Wire,
        WitElementKind::Edge => GeomElementKind::Edge,
        WitElementKind::Vertex => GeomElementKind::Vertex,
    }
}

fn from_element_kind(kind: GeomElementKind) -> WitElementKind {
    match kind {
        GeomElementKind::Solid => WitElementKind::Solid,
        GeomElementKind::Shell => WitElementKind::Shell,
        GeomElementKind::Face => WitElementKind::Face,
        GeomElementKind::Wire => WitElementKind::Wire,
        GeomElementKind::Edge => WitElementKind::Edge,
        GeomElementKind::Vertex => WitElementKind::Vertex,
    }
}

impl Guest for Component {
    type Shape = ShapeRecord;

    fn make_box(dx: f64, dy: f64, dz: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = backend().make_box(dx, dy, dz).map_err(error_to_wit)?;
        Ok(arena_insert(shape))
    }

    fn load_shape(data: Vec<u8>) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = backend()
            .load_shape(&data)
            .ok_or_else(|| invalid(WitInvalidReason::Other, "invalid BRep bytes"))?;
        Ok(arena_insert(shape))
    }

    fn capabilities() -> CapabilitySet {
        let caps = backend().capabilities();
        let mut supported = Vec::new();
        if caps.contains(ferrocad_geom::Capabilities::BOOLEANS) {
            supported.push("booleans".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::FILLET) {
            supported.push("fillet".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::CHAMFER) {
            supported.push("chamfer".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::TESSELLATION) {
            supported.push("tessellation".to_string());
        }
        if caps.contains(ferrocad_geom::Capabilities::TOPOLOGY) {
            supported.push("topology".to_string());
        }
        CapabilitySet {
            supported_ops: supported,
        }
    }
}

impl GuestShape for ShapeRecord {
    fn elements(&self, kind: WitElementKind) -> Result<Vec<String>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend()
            .elements(&shape, to_element_kind(kind))
            .into_iter()
            .map(|element| element.name)
            .collect())
    }

    fn resolve(&self, name: String) -> Result<Option<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().resolve(&shape, &name).map(arena_insert))
    }

    fn sub_shapes(&self, kind: WitElementKind) -> Result<Vec<ShapeHandle>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend()
            .elements(&shape, to_element_kind(kind))
            .into_iter()
            .map(|element| arena_insert(element.shape))
            .collect())
    }

    fn is_edge_degenerate(&self, edge: String) -> Result<bool, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let sub = backend().resolve(&shape, &edge).ok_or_else(|| {
            invalid(
                WitInvalidReason::UnresolvableElement,
                &format!("no element named {edge}"),
            )
        })?;
        backend().is_degenerate(&sub).map_err(error_to_wit)
    }

    fn fillet(&self, edges: Vec<String>, radius: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let available = backend().elements(&shape, GeomElementKind::Edge);
        let mut references = Vec::with_capacity(edges.len());
        for name in &edges {
            let found = available
                .iter()
                .find(|element| &element.name == name)
                .ok_or_else(|| {
                    invalid(
                        WitInvalidReason::EdgeNotOnShape,
                        &format!("unknown edge {name}"),
                    )
                })?;
            references.push(ferrocad_geom::ElementRef {
                shape: found.shape.clone(),
                name: found.name.clone(),
            });
        }
        let result = backend()
            .fillet(&shape, &references, radius)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn fuse(&self, other: ShapeBorrow<'_>, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        let result = backend().fuse(&a, &b, tolerance).map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn cut(&self, other: ShapeBorrow<'_>, tolerance: f64) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let a = arena_get(self.id)?;
        let b = arena_get(other.get::<ShapeRecord>().id)?;
        let result = backend().cut(&a, &b, tolerance).map_err(error_to_wit)?;
        Ok(arena_insert(result.shape))
    }

    fn place(&self, placement: WitPlacement) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = backend()
            .place(&shape, &to_placement(placement)?)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn moved(&self, placement: WitPlacement) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let result = backend()
            .moved(&shape, &to_placement(placement)?)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn transform_geometry(&self, matrix: Mat4x4) -> Result<ShapeHandle, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let values: [f64; 16] = matrix
            .m
            .try_into()
            .map_err(|_| invalid(WitInvalidReason::Other, "matrix must have 16 values"))?;
        let result = backend()
            .transform_geometry(&shape, &Matrix4 { m: values }, true)
            .map_err(error_to_wit)?;
        Ok(arena_insert(result))
    }

    fn bounds(&self) -> Result<Option<Bounds>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().bounds(&shape).map(|(min, max)| Bounds {
            min: to_vector(min),
            max: to_vector(max),
        }))
    }

    fn mass_properties(&self) -> Result<Option<MassProperties>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend()
            .mass_properties(&shape)
            .map(|mass| MassProperties {
                volume: mass.volume,
                area: mass.area,
                length: mass.length,
                center: to_vector(mass.center_of_mass),
            }))
    }

    fn shape_tolerance(&self) -> Result<f64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        backend().shape_tolerance(&shape).map_err(error_to_wit)
    }

    // BEGIN GENERATED: guest-shape (tools/gen_geometry_wit.py)
    fn static_moments(&self) -> Result<Option<Vec3>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().static_moments(&shape).map(vec3_from_array))
    }

    fn inertia_matrix(&self) -> Result<Option<Mat4x4>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().inertia_matrix(&shape).map(|matrix| mat4_to_wit(&matrix)))
    }

    fn principal_properties(&self) -> Result<Option<WitPrincipalProperties>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        Ok(backend().principal_properties(&shape).map(|properties| principal_to_wit(&properties)))
    }

    fn shape_type(&self) -> Option<ShapeType> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        backend().shape_type(&shape).and_then(|value| {
            Some(match value {
                "Compound" => ShapeType::Compound,
                "CompSolid" => ShapeType::CompSolid,
                "Solid" => ShapeType::Solid,
                "Shell" => ShapeType::Shell,
                "Face" => ShapeType::Face,
                "Wire" => ShapeType::Wire,
                "Edge" => ShapeType::Edge,
                "Vertex" => ShapeType::Vertex,
                "Shape" => ShapeType::Shape,
                _ => return None,
            })
        })
    }

    fn orientation(&self) -> Option<Orientation> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        backend().orientation(&shape).and_then(|value| {
            Some(match value {
                "Forward" => Orientation::Forward,
                "Reversed" => Orientation::Reversed,
                "Internal" => Orientation::Internal,
                "External" => Orientation::External,
                _ => return None,
            })
        })
    }
    // END GENERATED: guest-shape

    fn shape_hash(&self) -> Result<u64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        backend().shape_hash(&shape).map_err(error_to_wit)
    }

    fn is_valid(&self) -> bool {
        ensure_initialised();
        match arena_get(self.id) {
            Ok(shape) => backend().is_valid(&shape),
            Err(_) => false,
        }
    }

    fn element_kind(&self) -> Option<WitElementKind> {
        ensure_initialised();
        let shape = arena_get(self.id).ok()?;
        backend().element_kind(&shape).map(from_element_kind)
    }

    fn count_sub_shapes(&self, kind: String) -> Result<u64, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let count = backend()
            .count_sub_shapes(&shape, &kind)
            .map_err(error_to_wit)?;
        Ok(count as u64)
    }

    fn tessellate_binary(&self, options: WitTessellationOptions) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let options = GeomTessellationOptions {
            linear_deflection: options.linear,
            angular_deflection: options.angular,
            relative: options.relative,
        };
        let mesh = backend()
            .tessellate(&shape, &options)
            .map_err(error_to_wit)?;
        Ok(abi::Mesh(mesh).encode())
    }

    fn save_shape(&self) -> Result<Vec<u8>, Error> {
        ensure_initialised();
        let shape = arena_get(self.id)?;
        let bytes = backend().save_shape(&shape);
        if bytes.is_empty() {
            return Err(Error::Kernel(KernelError {
                operation: "save_shape".to_string(),
                message: "the kernel produced no BRep bytes".to_string(),
            }));
        }
        Ok(bytes)
    }
}

export!(Component);
