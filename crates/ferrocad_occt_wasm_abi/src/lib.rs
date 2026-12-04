//! Wire protocol shared by the FerroCAD OCCT wasm kernel and its hosts.
//!
//! The kernel exports three functions (spec §3.2):
//!
//! ```text
//! alloc(len: u32) -> u32
//! dealloc(ptr: u32, len: u32)
//! invoke(op_id: u32, req_ptr: u32, req_len: u32) -> u64   // (ptr << 32) | len
//! ```
//!
//! A host allocates a request buffer in guest memory with [`Op`]-specific bytes,
//! calls `invoke`, and reads back a response that starts with [`STATUS_OK`] or
//! [`STATUS_ERROR`]. Every value is little-endian. The packed return value is
//! `(ptr << 32) | len`, the kernel's own convention (not `ferrocad_addon`'s
//! `(len << 32) | ptr`); [`pack`] and [`unpack`] are the only places that know.
//!
//! The crate is deliberately kernel-free: it depends on `ferrocad_geom` for the
//! neutral [`Tessellation`] type, not on OCCT or Wasmtime.

use std::fmt;

use ferrocad_geom::Tessellation;
use ferrocad_types::{Placement, Rotation, Vector3};

/// Bumped whenever the request/response layout changes incompatibly.
pub const ABI_VERSION: u8 = 1;

/// The response body follows successfully.
pub const STATUS_OK: u8 = 0;
/// The response body is a UTF-8 kernel error message.
pub const STATUS_ERROR: u8 = 1;
/// The guest does not know the requested opcode (a newer host, an older
/// `.wasm`). The body is empty; the host maps this to
/// [`ferrocad_geom::UnsupportedOperation`].
pub const STATUS_UNSUPPORTED: u8 = 2;

/// Whether an [`Op`] backs a `GeometryBackend` method or is transport-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    /// A `GeometryBackend` method: the host proxy must implement it.
    Trait,
    /// Transport housekeeping (`ping`, `drop_shape`): the host may send it
    /// without a matching trait method.
    Internal,
}

/// Declare the op registry: the single source of truth for the [`Op`] enum, the
/// opcode map, the wire name, the kind, and the request/response layout.
///
/// Adding an op is **one entry here**. The macro derives the enum, [`Op::ALL`],
/// [`Op::from_u32`], [`Op::name`], [`Op::kind`], [`Op::method`] and the layout
/// descriptors; the guest `dispatch` match is exhaustive, so it fails to
/// compile until the arm is added, and `tools/wasm_ops.py --check` fails until
/// the host proxy method exists too.
///
/// The request/response descriptors are the declared wire layout (and feed docs
/// and the op gate); the typed encode/decode bodies stay explicit Rust for now.
#[macro_export]
macro_rules! op_registry {
    ($(
        $(#[$meta:meta])*
        $variant:ident = $code:literal, $wire:literal, $kind:ident,
        req = $request:literal, resp = $response:literal;
    )*) => {
        /// One kernel entry point. The numeric values are the wire format.
        #[repr(u32)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Op {
            $(
                $(#[$meta])*
                $variant = $code,
            )*
        }

        impl Op {
            /// Every op, in registry order.
            pub const ALL: &'static [Op] = &[$(Op::$variant),*];

            /// Decode a wire value, or `None` when it is not a known op.
            pub const fn from_u32(value: u32) -> Option<Self> {
                match value {
                    $($code => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// The opcode on the wire. Never renumber an existing op.
            pub const fn code(self) -> u32 {
                self as u32
            }

            /// The stable wire name (the `GeometryBackend` method for a trait op).
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }

            /// Whether the op backs a trait method or is transport-only.
            pub const fn kind(self) -> OpKind {
                match self {
                    $(Self::$variant => OpKind::$kind,)*
                }
            }

            /// The trait method this op backs, or `None` for an internal op.
            pub const fn method(self) -> Option<&'static str> {
                match self.kind() {
                    OpKind::Trait => Some(self.name()),
                    OpKind::Internal => None,
                }
            }

            /// The declared request layout.
            pub const fn request(self) -> &'static str {
                match self {
                    $(Self::$variant => $request,)*
                }
            }

            /// The declared response layout.
            pub const fn response(self) -> &'static str {
                match self {
                    $(Self::$variant => $response,)*
                }
            }
        }
    };
}

op_registry! {
    /// Empty request; the response is one byte, [`ABI_VERSION`].
    Ping = 0, "ping", Internal, req = "none", resp = "u8 abi_version";
    /// A box with its corner at the origin.
    MakeBox = 1, "make_box", Trait,
        req = "f64 length, f64 width, f64 height", resp = "u32 shape_id";
    /// Display tessellation of a shape.
    Tessellate = 2, "tessellate", Trait,
        req = "u32 shape_id, opt_f64 linear, f64 angular, u8 relative",
        resp = "encoded Tessellation";
    /// Drop an arena entry (the host's last handle was released).
    DropShape = 3, "drop_shape", Internal, req = "u32 shape_id", resp = "none";
    /// Boolean union.
    Fuse = 4, "fuse", Trait,
        req = "u32 a, u32 b, f64 tolerance", resp = "u32 shape_id";
    /// Boolean difference.
    Cut = 5, "cut", Trait,
        req = "u32 a, u32 b, f64 tolerance", resp = "u32 shape_id";
    /// Serialise a shape to BRep bytes.
    SaveShape = 6, "save_shape", Trait, req = "u32 shape_id", resp = "raw BRep bytes";
    /// Reconstruct a shape from BRep bytes.
    LoadShape = 7, "load_shape", Trait, req = "raw BRep bytes", resp = "u32 shape_id";
    /// Fillet named edges.
    Fillet = 8, "fillet", Trait,
        req = "u32 shape_id, u32 count, count × string, f64 radius",
        resp = "u32 shape_id";
    /// Resolve a positional element name.
    Resolve = 9, "resolve", Trait,
        req = "u32 shape_id, string name", resp = "u8 present, u32 shape_id when present";
    /// Enumerate the sub-elements of one kind.
    Elements = 10, "elements", Trait,
        req = "u32 shape_id, u8 kind",
        resp = "u32 count, count × (string name, u32 shape_id)";
    /// Write STEP bytes.
    StepBytes = 11, "step_bytes", Trait, req = "u32 shape_id", resp = "raw STEP bytes";
    /// Read STEP bytes.
    FromStepBytes = 12, "from_step_bytes", Trait, req = "raw STEP bytes", resp = "u32 shape_id";
    /// Apply a placement, returning a new shape.
    Place = 13, "place", Trait, req = "u32 shape_id, placement", resp = "u32 shape_id";
    /// Re-bake a shape's placement in place.
    Relocate = 14, "relocate", Trait, req = "u32 shape_id, placement", resp = "u32 shape_id";
    /// Length, area, volume and centre of mass of a shape.
    MassProperties = 15, "mass_properties", Trait, req = "u32 shape_id",
        resp = "u8 present, when present: 6 × f64 length, area, volume, centre";
    /// Axis-aligned bounds `(min, max)` of a shape.
    Bounds = 16, "bounds", Trait, req = "u32 shape_id",
        resp = "u8 present, when present: 6 × f64 min.xyz, max.xyz";
    /// First moments of volume `(lx, ly, lz)`.
    StaticMoments = 17, "static_moments", Trait, req = "u32 shape_id",
        resp = "u8 present, when present: 3 × f64";
    /// The 4×4 inertia matrix.
    InertiaMatrix = 18, "inertia_matrix", Trait, req = "u32 shape_id",
        resp = "u8 present, when present: 16 × f64";
    /// Bounds refined with the triangulation and tolerance flags.
    OptimalBounds = 19, "optimal_bounds", Trait,
        req = "u32 shape_id, u8 use_triangulation, u8 use_tolerance",
        resp = "u8 present, when present: 6 × f64 min.xyz, max.xyz";
}

/// Pack a guest buffer as `(ptr << 32) | len`.
pub const fn pack(ptr: u32, len: u32) -> u64 {
    ((ptr as u64) << 32) | (len as u64)
}

/// Unpack a buffer produced by [`pack`].
pub const fn unpack(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xffff_ffff) as u32)
}

/// Wrap a successful response body.
pub fn ok(body: &[u8]) -> Vec<u8> {
    let mut response = Vec::with_capacity(body.len() + 1);
    response.push(STATUS_OK);
    response.extend_from_slice(body);
    response
}

/// Wrap a kernel error message.
pub fn error(message: &str) -> Vec<u8> {
    let mut response = Vec::with_capacity(message.len() + 1);
    response.push(STATUS_ERROR);
    response.extend_from_slice(message.as_bytes());
    response
}

/// Wrap an unknown-opcode response.
///
/// Distinct from [`error`] so the host can report a missing op as
/// [`ferrocad_geom::UnsupportedOperation`] rather than a kernel failure. This
/// is what makes a newer host calling an older `.wasm` degrade cleanly.
pub fn unsupported() -> Vec<u8> {
    vec![STATUS_UNSUPPORTED]
}

/// A malformed request or response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireError(pub &'static str);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for WireError {}

/// Builds an op request or an op response body.
#[derive(Default)]
pub struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.bytes.push(value);
        self
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn f32(&mut self, value: f32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn f64(&mut self, value: f64) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn opt_f64(&mut self, value: Option<f64>) -> &mut Self {
        match value {
            Some(value) => {
                self.u8(1);
                self.f64(value)
            }
            None => self.u8(0),
        }
    }

    pub fn string(&mut self, value: &str) -> &mut Self {
        self.u32(value.len() as u32);
        self.bytes.extend_from_slice(value.as_bytes());
        self
    }

    pub fn raw_bytes(&mut self, value: &[u8]) -> &mut Self {
        self.u32(value.len() as u32);
        self.bytes.extend_from_slice(value);
        self
    }

    pub fn u32_list(&mut self, values: &[u32]) -> &mut Self {
        self.u32(values.len() as u32);
        for value in values {
            self.u32(*value);
        }
        self
    }

    pub fn f32x3_list(&mut self, values: &[[f32; 3]]) -> &mut Self {
        self.u32(values.len() as u32);
        for value in values {
            self.f32(value[0]).f32(value[1]).f32(value[2]);
        }
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Reads an op request or an op response body.
pub struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(WireError("truncated request"))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }

    pub fn u32(&mut self) -> Result<u32, WireError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn f32(&mut self) -> Result<f32, WireError> {
        let bytes = self.take(4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn f64(&mut self) -> Result<f64, WireError> {
        let bytes = self.take(8)?;
        Ok(f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    pub fn opt_f64(&mut self) -> Result<Option<f64>, WireError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.f64()?)),
            _ => Err(WireError("invalid optional flag")),
        }
    }

    pub fn string(&mut self) -> Result<String, WireError> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| WireError("invalid UTF-8 string"))
    }

    pub fn raw_bytes(&mut self) -> Result<Vec<u8>, WireError> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }

    pub fn u32_list(&mut self) -> Result<Vec<u32>, WireError> {
        let len = self.u32()? as usize;
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push(self.u32()?);
        }
        Ok(values)
    }

    pub fn f32x3_list(&mut self) -> Result<Vec<[f32; 3]>, WireError> {
        let len = self.u32()? as usize;
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push([self.f32()?, self.f32()?, self.f32()?]);
        }
        Ok(values)
    }
}

/// Encode a tessellation as [`Op::Tessellate`]'s response body.
pub fn encode_tessellation(tessellation: &Tessellation) -> Vec<u8> {
    let mut writer = Writer::new();
    writer
        .f32x3_list(&tessellation.positions)
        .f32x3_list(&tessellation.normals)
        .u32_list(&tessellation.triangles)
        .u32_list(&tessellation.triangle_parts)
        .u32_list(&tessellation.edges)
        .u32_list(&tessellation.segment_parts)
        .u32_list(&tessellation.vertices)
        .u32_list(&tessellation.vertex_parts);
    writer.u32(tessellation.parts.len() as u32);
    for part in &tessellation.parts {
        writer.string(part);
    }
    writer.finish()
}

/// Decode the body [`encode_tessellation`] produced.
pub fn decode_tessellation(bytes: &[u8]) -> Result<Tessellation, WireError> {
    let mut reader = Reader::new(bytes);
    let positions = reader.f32x3_list()?;
    let normals = reader.f32x3_list()?;
    let triangles = reader.u32_list()?;
    let triangle_parts = reader.u32_list()?;
    let edges = reader.u32_list()?;
    let segment_parts = reader.u32_list()?;
    let vertices = reader.u32_list()?;
    let vertex_parts = reader.u32_list()?;
    let part_count = reader.u32()? as usize;
    let mut parts = Vec::with_capacity(part_count);
    for _ in 0..part_count {
        parts.push(reader.string()?);
    }
    Ok(Tessellation {
        positions,
        normals,
        triangles,
        triangle_parts,
        edges,
        segment_parts,
        vertices,
        vertex_parts,
        parts,
    })
}

/// Encode a placement: base, quaternion, and the optional explicit axis.
pub fn write_placement<'a>(writer: &'a mut Writer, placement: &Placement) -> &'a mut Writer {
    writer
        .f64(placement.base.x)
        .f64(placement.base.y)
        .f64(placement.base.z)
        .f64(placement.rotation.q[0])
        .f64(placement.rotation.q[1])
        .f64(placement.rotation.q[2])
        .f64(placement.rotation.q[3]);
    match placement.rotation.raw_axis {
        Some(axis) => {
            writer.u8(1).f64(axis.x).f64(axis.y).f64(axis.z);
        }
        None => {
            writer.u8(0);
        }
    }
    writer
}

/// Decode a placement written by [`write_placement`].
pub fn read_placement(reader: &mut Reader<'_>) -> Result<Placement, WireError> {
    let base = Vector3::new(reader.f64()?, reader.f64()?, reader.f64()?);
    let q = [reader.f64()?, reader.f64()?, reader.f64()?, reader.f64()?];
    let raw_axis = match reader.u8()? {
        0 => None,
        1 => Some(Vector3::new(reader.f64()?, reader.f64()?, reader.f64()?)),
        _ => return Err(WireError("invalid placement axis flag")),
    };
    Ok(Placement {
        base,
        rotation: Rotation { q, raw_axis },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_is_well_formed() {
        use std::collections::BTreeSet;

        let mut codes = BTreeSet::new();
        let mut names = BTreeSet::new();
        for op in Op::ALL {
            assert!(codes.insert(op.code()), "duplicate opcode {}", op.code());
            assert_eq!(Op::from_u32(op.code()), Some(*op));
            assert!(names.insert(op.name()), "duplicate name {}", op.name());
            assert!(!op.request().is_empty());
            assert!(!op.response().is_empty());
            match op.kind() {
                OpKind::Trait => assert_eq!(op.method(), Some(op.name())),
                OpKind::Internal => assert_eq!(op.method(), None),
            }
        }
        assert_eq!(Op::ALL.len(), 20);

        // Wire stability: an existing op is never renumbered.
        let pinned = [
            (Op::Ping, 0),
            (Op::MakeBox, 1),
            (Op::Tessellate, 2),
            (Op::DropShape, 3),
            (Op::Fuse, 4),
            (Op::Cut, 5),
            (Op::SaveShape, 6),
            (Op::LoadShape, 7),
            (Op::Fillet, 8),
            (Op::Resolve, 9),
            (Op::Elements, 10),
            (Op::StepBytes, 11),
            (Op::FromStepBytes, 12),
            (Op::Place, 13),
            (Op::Relocate, 14),
            (Op::MassProperties, 15),
            (Op::Bounds, 16),
            (Op::StaticMoments, 17),
            (Op::InertiaMatrix, 18),
            (Op::OptimalBounds, 19),
        ];
        for (op, code) in pinned {
            assert_eq!(op.code(), code);
        }
        assert_eq!(Op::Ping.kind(), OpKind::Internal);
        assert_eq!(Op::DropShape.kind(), OpKind::Internal);
        assert_eq!(Op::MakeBox.method(), Some("make_box"));
    }

    #[test]
    fn round_trips_a_tessellation() {
        let tessellation = Tessellation {
            positions: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            normals: vec![[0.0, 0.0, 1.0]],
            triangles: vec![0, 1, 0],
            triangle_parts: vec![7],
            edges: vec![0, 1],
            segment_parts: vec![3],
            vertices: vec![0, 1],
            vertex_parts: vec![1, 2],
            parts: vec!["Face1".to_string(), "Edge3".to_string()],
        };
        let bytes = encode_tessellation(&tessellation);
        assert_eq!(decode_tessellation(&bytes).unwrap(), tessellation);
    }

    #[test]
    fn packs_and_unpacks() {
        assert_eq!(unpack(pack(0x1234_5678, 0x9abc)), (0x1234_5678, 0x9abc));
    }

    #[test]
    fn round_trips_a_placement() {
        let placement = Placement {
            base: Vector3::new(1.0, 2.0, 3.0),
            rotation: Rotation {
                q: [0.0, 0.0, 0.0, 1.0],
                raw_axis: Some(Vector3::new(0.0, 0.0, 1.0)),
            },
        };
        let mut writer = Writer::new();
        write_placement(&mut writer, &placement);
        let bytes = writer.finish();
        let mut reader = Reader::new(&bytes);
        let decoded = read_placement(&mut reader).unwrap();
        assert_eq!(decoded.base, placement.base);
        assert_eq!(decoded.rotation.q, placement.rotation.q);
        assert_eq!(decoded.rotation.raw_axis, placement.rotation.raw_axis);
    }

    #[test]
    fn rejects_a_truncated_request() {
        let mut reader = Reader::new(&[1, 2]);
        assert_eq!(reader.u32(), Err(WireError("truncated request")));
    }
}
