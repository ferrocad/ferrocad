//! The binary `stage_meshes` payload shared by a bundle and its hosts.
//!
//! This is the productionized form of the spike codec: one magic/version word, a
//! row count, then each row's fields. Arrays are `u32` counts followed by
//! little-endian elements; strings are `u32` length + UTF-8; options are a `u8`
//! tag. The decoder rejects truncation, oversized lengths and trailing bytes.
//!
//! The struct mirrors `ferrocad_shell_api::display::StageMeshRow`, so the host
//! conversion is field-for-field. The JSON hook stays; this module only serves
//! the optional `ferrocad_stage_meshes_bin` export.

use serde::{Deserialize, Serialize};

pub const MAGIC: [u8; 4] = *b"FCMB";
pub const VERSION: u8 = 1;

/// A placement in the wire form (the host converts it to `ferrocad_types::Placement`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlacementWire {
    pub base: [f64; 3],
    pub q: [f64; 4],
    pub raw_axis: Option<[f64; 3]>,
}

/// One `StageMesh` row.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub entity: u32,
    pub object: String,
    pub label: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub triangles: Vec<u32>,
    pub triangle_parts: Vec<u32>,
    pub edges: Vec<u32>,
    pub segment_parts: Vec<u32>,
    pub vertices: Vec<u32>,
    pub vertex_parts: Vec<u32>,
    pub parts: Vec<String>,
    pub origin: Option<[f32; 3]>,
    pub placement: Option<PlacementWire>,
    pub color: Option<[f32; 4]>,
    pub display: Option<String>,
}

/// A malformed binary body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError(pub &'static str);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for DecodeError {}

/// Encode rows for the `ferrocad_stage_meshes_bin` export.
pub fn encode(rows: &[Row]) -> Vec<u8> {
    let mut writer = Writer::default();
    writer.bytes(&MAGIC);
    writer.u8(VERSION);
    writer.u32(rows.len() as u32);
    for row in rows {
        writer.u32(row.entity);
        writer.string(&row.object);
        writer.string(&row.label);
        writer.f32x3_list(&row.positions);
        writer.f32x3_list(&row.normals);
        writer.u32_list(&row.triangles);
        writer.u32_list(&row.triangle_parts);
        writer.u32_list(&row.edges);
        writer.u32_list(&row.segment_parts);
        writer.u32_list(&row.vertices);
        writer.u32_list(&row.vertex_parts);
        writer.string_list(&row.parts);
        writer.option_f32x3(row.origin.as_ref());
        match row.placement.as_ref() {
            None => writer.u8(0),
            Some(placement) => {
                writer.u8(1);
                writer.f64x3(&placement.base);
                writer.f64x4(&placement.q);
                writer.option_f64x3(placement.raw_axis.as_ref());
            }
        }
        writer.option_f32x4(row.color.as_ref());
        match row.display.as_deref() {
            None => writer.u8(0),
            Some(display) => {
                writer.u8(1);
                writer.string(display);
            }
        }
    }
    writer.finish()
}

/// Decode the body `encode` produced.
pub fn decode(bytes: &[u8]) -> Result<Vec<Row>, DecodeError> {
    let mut reader = Reader::new(bytes);
    if reader.take(4)? != MAGIC {
        return Err(DecodeError("bad magic"));
    }
    if reader.u8()? != VERSION {
        return Err(DecodeError("unsupported version"));
    }
    let count = reader.u32()? as usize;
    reader.check_len(count, 4)?;
    let mut rows = Vec::with_capacity(count);
    for _ in 0..count {
        let mut row = Row {
            entity: reader.u32()?,
            object: reader.string()?,
            label: reader.string()?,
            positions: reader.f32x3_list()?,
            normals: reader.f32x3_list()?,
            triangles: reader.u32_list()?,
            triangle_parts: reader.u32_list()?,
            edges: reader.u32_list()?,
            segment_parts: reader.u32_list()?,
            vertices: reader.u32_list()?,
            vertex_parts: reader.u32_list()?,
            parts: reader.string_list()?,
            ..Row::default()
        };
        row.origin = reader.option_f32x3()?;
        row.placement = match reader.u8()? {
            0 => None,
            1 => Some(PlacementWire {
                base: reader.f64x3()?,
                q: reader.f64x4()?,
                raw_axis: reader.option_f64x3()?,
            }),
            _ => return Err(DecodeError("bad placement tag")),
        };
        row.color = reader.option_f32x4()?;
        row.display = match reader.u8()? {
            0 => None,
            1 => Some(reader.string()?),
            _ => return Err(DecodeError("bad display tag")),
        };
        rows.push(row);
    }
    reader.finish()?;
    Ok(rows)
}

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn bytes(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }

    fn f32(&mut self, value: f32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn f64(&mut self, value: f64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn string(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.bytes(value.as_bytes());
    }

    fn string_list(&mut self, values: &[String]) {
        self.u32(values.len() as u32);
        for value in values {
            self.string(value);
        }
    }

    fn u32_list(&mut self, values: &[u32]) {
        self.u32(values.len() as u32);
        for value in values {
            self.u32(*value);
        }
    }

    fn f32x3_list(&mut self, values: &[[f32; 3]]) {
        self.u32(values.len() as u32);
        for value in values {
            self.f32x3(value);
        }
    }

    fn f32x3(&mut self, value: &[f32; 3]) {
        self.f32(value[0]);
        self.f32(value[1]);
        self.f32(value[2]);
    }

    fn f64x3(&mut self, value: &[f64; 3]) {
        self.f64(value[0]);
        self.f64(value[1]);
        self.f64(value[2]);
    }

    fn f64x4(&mut self, value: &[f64; 4]) {
        self.f64(value[0]);
        self.f64(value[1]);
        self.f64(value[2]);
        self.f64(value[3]);
    }

    fn option_f32x3(&mut self, value: Option<&[f32; 3]>) {
        match value {
            None => self.u8(0),
            Some(value) => {
                self.u8(1);
                self.f32x3(value);
            }
        }
    }

    fn option_f32x4(&mut self, value: Option<&[f32; 4]>) {
        match value {
            None => self.u8(0),
            Some(value) => {
                self.u8(1);
                for item in value {
                    self.f32(*item);
                }
            }
        }
    }

    fn option_f64x3(&mut self, value: Option<&[f64; 3]>) {
        match value {
            None => self.u8(0),
            Some(value) => {
                self.u8(1);
                self.f64x3(value);
            }
        }
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.position
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], DecodeError> {
        let end = self
            .position
            .checked_add(length)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(DecodeError("truncated body"))?;
        let slice = &self.bytes[self.position..end];
        self.position = end;
        Ok(slice)
    }

    fn check_len(&self, count: usize, element_size: usize) -> Result<(), DecodeError> {
        if count > self.remaining() / element_size {
            return Err(DecodeError("length exceeds body"));
        }
        Ok(())
    }

    fn finish(self) -> Result<(), DecodeError> {
        if self.position == self.bytes.len() {
            Ok(())
        } else {
            Err(DecodeError("trailing bytes"))
        }
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn f32(&mut self) -> Result<f32, DecodeError> {
        let bytes = self.take(4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn f64(&mut self) -> Result<f64, DecodeError> {
        let bytes = self.take(8)?;
        Ok(f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn string(&mut self) -> Result<String, DecodeError> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError("invalid UTF-8"))
    }

    fn string_list(&mut self) -> Result<Vec<String>, DecodeError> {
        let length = self.u32()? as usize;
        self.check_len(length, 4)?;
        let mut values = Vec::with_capacity(length);
        for _ in 0..length {
            values.push(self.string()?);
        }
        Ok(values)
    }

    fn u32_list(&mut self) -> Result<Vec<u32>, DecodeError> {
        let length = self.u32()? as usize;
        self.check_len(length, 4)?;
        let mut values = Vec::with_capacity(length);
        for _ in 0..length {
            values.push(self.u32()?);
        }
        Ok(values)
    }

    fn f32x3_list(&mut self) -> Result<Vec<[f32; 3]>, DecodeError> {
        let length = self.u32()? as usize;
        self.check_len(length, 12)?;
        let mut values = Vec::with_capacity(length);
        for _ in 0..length {
            values.push(self.f32x3()?);
        }
        Ok(values)
    }

    fn f32x3(&mut self) -> Result<[f32; 3], DecodeError> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }

    fn f64x3(&mut self) -> Result<[f64; 3], DecodeError> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }

    fn f64x4(&mut self) -> Result<[f64; 4], DecodeError> {
        Ok([self.f64()?, self.f64()?, self.f64()?, self.f64()?])
    }

    fn option_f32x3(&mut self) -> Result<Option<[f32; 3]>, DecodeError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.f32x3()?)),
            _ => Err(DecodeError("bad option tag")),
        }
    }

    fn option_f32x4(&mut self) -> Result<Option<[f32; 4]>, DecodeError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some([self.f32()?, self.f32()?, self.f32()?, self.f32()?])),
            _ => Err(DecodeError("bad option tag")),
        }
    }

    fn option_f64x3(&mut self) -> Result<Option<[f64; 3]>, DecodeError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.f64x3()?)),
            _ => Err(DecodeError("bad option tag")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Row {
        Row {
            entity: 7,
            object: "Spring".to_string(),
            label: "Spring".to_string(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            triangles: vec![0, 1, 2],
            triangle_parts: vec![0],
            parts: vec!["Face1".to_string()],
            origin: Some([1.0, 2.0, 3.0]),
            placement: Some(PlacementWire {
                base: [1.0, 2.0, 3.0],
                q: [0.0, 0.0, 0.0, 1.0],
                raw_axis: Some([0.0, 0.0, 1.0]),
            }),
            color: Some([0.35, 0.55, 0.85, 1.0]),
            display: Some("shaded".to_string()),
            ..Row::default()
        }
    }

    #[test]
    fn round_trips_a_row() {
        let rows = vec![row(), Row::default()];
        assert_eq!(decode(&encode(&rows)).unwrap(), rows);
    }

    #[test]
    fn rejects_a_truncated_body() {
        let bytes = encode(&[row()]);
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut bytes = encode(&[row()]);
        bytes.push(0);
        assert!(decode(&bytes).is_err());
    }
}
