//! The raw, length-prefixed codec for [`Tessellation`].
//!
//! Tessellation bodies are the one payload large enough that `postcard`'s
//! varint overhead matters, so they use a hand-written codec instead: fixed
//! little-endian `u32` / `f32` values, with every list length-prefixed by a
//! `u32`.
//!
//! The codec is kernel-neutral: it serialises [`Tessellation`] and nothing
//! else, so a host can share it with any guest kernel (OCCT or otherwise)
//! without depending on an OCCT crate. It deliberately uses no `serde` types
//! and its own error type, which keeps [`ferrocad_geom`] lean.
//!
//! The reader is hardened against a corrupt or hostile peer: every length is
//! checked against the remaining bytes before any allocation, and decoding
//! rejects trailing bytes.

use crate::Tessellation;

/// A malformed tessellation body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TessellationError(pub &'static str);

impl std::fmt::Display for TessellationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for TessellationError {}

/// Encode a tessellation into the raw, length-prefixed body.
///
/// The body is destructured so adding a field to [`Tessellation`] is a compile
/// error here rather than a silently dropped value on the wire.
pub fn encode_tessellation(tessellation: &Tessellation) -> Vec<u8> {
    let Tessellation {
        positions,
        normals,
        triangles,
        triangle_parts,
        edges,
        segment_parts,
        vertices,
        vertex_parts,
        parts,
    } = tessellation;
    let mut writer = Writer::new();
    writer
        .f32x3_list(positions)
        .f32x3_list(normals)
        .u32_list(triangles)
        .u32_list(triangle_parts)
        .u32_list(edges)
        .u32_list(segment_parts)
        .u32_list(vertices)
        .u32_list(vertex_parts);
    writer.u32(parts.len() as u32);
    for part in parts {
        writer.string(part);
    }
    writer.finish()
}

/// Decode a body produced by [`encode_tessellation`].
///
/// Every list length is validated against the remaining buffer, and trailing
/// bytes are rejected.
pub fn decode_tessellation(bytes: &[u8]) -> Result<Tessellation, TessellationError> {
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
    reader.check_len(part_count, 4)?;
    let mut parts = Vec::with_capacity(part_count);
    for _ in 0..part_count {
        parts.push(reader.string()?);
    }
    reader.finish()?;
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

/// Builds a tessellation body.
#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self::default()
    }

    fn u32(&mut self, value: u32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }

    fn f32(&mut self, value: f32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }

    fn string(&mut self, value: &str) -> &mut Self {
        self.u32(value.len() as u32);
        self.bytes.extend_from_slice(value.as_bytes());
        self
    }

    fn u32_list(&mut self, values: &[u32]) -> &mut Self {
        self.u32(values.len() as u32);
        for value in values {
            self.u32(*value);
        }
        self
    }

    fn f32x3_list(&mut self, values: &[[f32; 3]]) -> &mut Self {
        self.u32(values.len() as u32);
        for value in values {
            self.f32(value[0]).f32(value[1]).f32(value[2]);
        }
        self
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Reads a tessellation body.
///
/// Hardened against a corrupt or hostile guest: every length prefix is checked
/// against the remaining bytes before any allocation, and [`Reader::finish`]
/// rejects trailing bytes.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    /// Bytes not yet consumed.
    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    /// Reject trailing bytes: the body must have been consumed exactly.
    fn finish(self) -> Result<(), TessellationError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(TessellationError("trailing bytes"))
        }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], TessellationError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(TessellationError("truncated request"))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Reject a claimed element count that cannot fit in the remaining bytes.
    fn check_len(&self, len: usize, element_size: usize) -> Result<(), TessellationError> {
        if len > self.remaining() / element_size {
            return Err(TessellationError("length exceeds buffer"));
        }
        Ok(())
    }

    fn u32(&mut self) -> Result<u32, TessellationError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn f32(&mut self) -> Result<f32, TessellationError> {
        let bytes = self.take(4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn string(&mut self) -> Result<String, TessellationError> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| TessellationError("invalid UTF-8 string"))
    }

    fn u32_list(&mut self) -> Result<Vec<u32>, TessellationError> {
        let len = self.u32()? as usize;
        self.check_len(len, 4)?;
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push(self.u32()?);
        }
        Ok(values)
    }

    fn f32x3_list(&mut self) -> Result<Vec<[f32; 3]>, TessellationError> {
        let len = self.u32()? as usize;
        self.check_len(len, 12)?;
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push([self.f32()?, self.f32()?, self.f32()?]);
        }
        Ok(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_tessellation() {
        let mesh = Tessellation {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            triangles: vec![0, 1, 2],
            triangle_parts: vec![0],
            edges: vec![0, 1],
            segment_parts: vec![0],
            vertices: vec![0, 1, 2],
            vertex_parts: vec![0, 0, 0],
            parts: vec!["Face1".to_string()],
        };
        let decoded = decode_tessellation(&encode_tessellation(&mesh)).unwrap();
        assert_eq!(decoded, mesh);
    }

    #[test]
    fn rejects_a_truncated_request() {
        let mut reader = Reader::new(&[1, 2]);
        assert_eq!(reader.u32(), Err(TessellationError("truncated request")));
    }

    #[test]
    fn rejects_a_list_length_that_exceeds_the_buffer() {
        // A fabricated element count must not drive an allocation.
        let bytes = u32::MAX.to_le_bytes();
        let mut reader = Reader::new(&bytes);
        assert_eq!(
            reader.u32_list(),
            Err(TessellationError("length exceeds buffer"))
        );
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut body = encode_tessellation(&Tessellation::default());
        body.push(0);
        assert_eq!(
            decode_tessellation(&body),
            Err(TessellationError("trailing bytes"))
        );
    }
}
