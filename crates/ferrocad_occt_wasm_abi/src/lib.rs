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

/// One kernel entry point. The numeric values are the wire format.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Empty request; the response is one byte, [`ABI_VERSION`].
    Ping = 0,
    /// `f64 length, f64 width, f64 height` → `u32 shape_id`.
    MakeBox = 1,
    /// `u32 shape_id, opt_f64 linear, f64 angular, u8 relative` → encoded [`Tessellation`].
    Tessellate = 2,
    /// `u32 shape_id` → empty.
    DropShape = 3,
    /// `u32 a, u32 b, f64 tolerance` → `u32 shape_id`.
    Fuse = 4,
    /// `u32 a, u32 b, f64 tolerance` → `u32 shape_id`.
    Cut = 5,
    /// `u32 shape_id` → raw BRep bytes.
    SaveShape = 6,
    /// raw BRep bytes → `u32 shape_id`.
    LoadShape = 7,
    /// `u32 shape_id, u32 count, count × string, f64 radius` → `u32 shape_id`.
    Fillet = 8,
    /// `u32 shape_id, string name` → `u8 present, u32 shape_id when present`.
    Resolve = 9,
    /// `u32 shape_id, u8 kind` → `u32 count, count × (string name, u32 shape_id)`.
    Elements = 10,
    /// `u32 shape_id` → raw STEP bytes.
    StepBytes = 11,
    /// raw STEP bytes → `u32 shape_id`.
    FromStepBytes = 12,
    /// `u32 shape_id, placement` → `u32 shape_id`.
    Place = 13,
    /// `u32 shape_id, placement` → `u32 shape_id`.
    Relocate = 14,
}

impl Op {
    /// Decode a wire value, or `None` when it is not a known op.
    pub const fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Ping),
            1 => Some(Self::MakeBox),
            2 => Some(Self::Tessellate),
            3 => Some(Self::DropShape),
            4 => Some(Self::Fuse),
            5 => Some(Self::Cut),
            6 => Some(Self::SaveShape),
            7 => Some(Self::LoadShape),
            8 => Some(Self::Fillet),
            9 => Some(Self::Resolve),
            10 => Some(Self::Elements),
            11 => Some(Self::StepBytes),
            12 => Some(Self::FromStepBytes),
            13 => Some(Self::Place),
            14 => Some(Self::Relocate),
            _ => None,
        }
    }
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
