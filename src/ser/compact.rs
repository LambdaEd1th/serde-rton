//! Compact output is buffered so that offsets can be patched in place.
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write;

use byteorder::{LittleEndian, WriteBytesExt};
use integer_encoding::VarIntWriter;

use super::{fits_latin1_string, write_latin1, write_utf8_string_payload};
use crate::{
    BinaryField, Error, Result, Rtid, RtonTag, Value,
    frame::Style,
    tags::{COMPACT_FILE_VERSION, FILE_FOOTER, FILE_HEADER},
};

/// Serializes a semantic [`Value`] into PvZ2's compact runtime RTON form.
///
/// Compact RTON uses version [`COMPACT_FILE_VERSION`] and compact tags such as
/// `0xB0`-`0xBC`. It is intended for runtime-compatible semantic output rather
/// than preserving every original standard RTON tag.
pub fn to_compact_bytes(value: &Value) -> Result<Vec<u8>> {
    encode(value, &[], &[], 0, false)
}

/// Serialize a semantic [`Value`] as compact runtime RTON into `writer`.
pub fn to_compact_writer<W: Write>(mut writer: W, value: &Value) -> Result<()> {
    writer.write_all(&to_compact_bytes(value)?)?;
    Ok(())
}

/// Convert a complete frame to Compact, preserving spare array capacity.
/// Unused offsets are limited to the larger of 64 MiB and the input size.
/// Use [`to_compact_bytes`] instead after editing the value tree. A plain
/// [`Value::Array`] represents its elements and has no capacity metadata.
pub fn transcode_to_compact(bytes: &[u8]) -> Result<Vec<u8>> {
    decode_and_compact(bytes).map(|(_, compact)| compact)
}

/// Return both the decoded source and the compact frame in one pass.
/// Editors can build their index from the same tree used for the conversion.
/// The same spare capacity limit as [`transcode_to_compact`] applies.
pub fn decode_and_compact(bytes: &[u8]) -> Result<(Value, Vec<u8>)> {
    let frame = crate::Frame::from_bytes(bytes)?;
    let compact = frame.to_compact()?;
    Ok((frame.into_value(), compact))
}

pub(crate) fn encode(
    value: &Value,
    capacities: &[usize],
    styles: &[Style],
    spare_slots: usize,
    china: bool,
) -> Result<Vec<u8>> {
    let mut writer = CompactRtonWriter {
        bytes: Vec::new(),
        offsets: Default::default(),
        styles: styles.iter(),
        china,
        capacities: capacities.iter(),
        spare_slots,
    };
    writer.write_header()?;
    writer.write_value(value)?;
    writer.write_footer()?;
    Ok(writer.bytes)
}

struct CompactRtonWriter<'a> {
    bytes: Vec<u8>,
    offsets: [HashMap<Cow<'a, str>, u32>; 2],
    styles: std::slice::Iter<'a, Style>,
    china: bool,
    // Captured in pre-order and used only while transcoding the exact tree.
    capacities: std::slice::Iter<'a, usize>,
    spare_slots: usize,
}

impl<'a> CompactRtonWriter<'a> {
    fn write_header(&mut self) -> Result<()> {
        self.bytes.write_all(FILE_HEADER)?;
        self.bytes.write_u32::<LittleEndian>(COMPACT_FILE_VERSION)?;
        Ok(())
    }

    fn write_footer(&mut self) -> Result<()> {
        self.bytes.write_all(FILE_FOOTER)?;
        Ok(())
    }

    fn position_u32(&self) -> Result<u32> {
        u32::try_from(self.bytes.len())
            .map_err(|_| Error::Message("Compact RTON exceeds u32".into()))
    }

    fn patch_u32(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u8_tag(&mut self, tag: RtonTag) -> Result<()> {
        self.bytes.write_u8(tag as u8)?;
        Ok(())
    }

    fn write_aux_placeholder(&mut self) -> Result<usize> {
        let offset = self.bytes.len();
        self.bytes.write_u32::<LittleEndian>(0)?;
        Ok(offset)
    }

    fn write_string(&mut self, text: &'a str, paired: bool) -> Result<Option<usize>> {
        let wide =
            self.styles.next().copied().unwrap_or_default().wide() || !fits_latin1_string(text);
        self.write_compact_string(Cow::Borrowed(text), paired, wide)
    }

    fn write_compact_string(
        &mut self,
        value: Cow<'a, str>,
        paired: bool,
        wide: bool,
    ) -> Result<Option<usize>> {
        use RtonTag::*;
        let index = usize::from(wide);
        let offset = self.offsets[index].get(value.as_ref()).copied();
        let latin = !wide;
        self.write_u8_tag(match (latin, paired, offset.is_some()) {
            (true, false, false) => CompactLatin1StringDefinition,
            (true, false, true) => CompactLatin1StringReference,
            (true, true, false) => CompactLatin1StringDefinitionWithValueOffset,
            (true, true, true) => CompactLatin1StringReferenceWithValueOffset,
            (false, false, false) => CompactUtf32StringDefinition,
            (false, false, true) => CompactUtf32StringReference,
            (false, true, false) => CompactUtf32StringDefinitionWithValueOffset,
            (false, true, true) => CompactUtf32StringReferenceWithValueOffset,
        })?;
        if let Some(offset) = offset {
            self.bytes.write_u32::<LittleEndian>(offset)?;
        } else {
            let byte_len = u32::try_from(value.chars().count())
                .ok()
                .and_then(|n| n.checked_add(1))
                .and_then(|n| n.checked_mul(if latin { 1 } else { 4 }))
                .ok_or_else(|| Error::Message("Compact string length exceeds u32".into()))?;
            self.bytes.write_u32::<LittleEndian>(byte_len)?;
            let offset = self.position_u32()?;
            if latin {
                write_latin1(&mut self.bytes, &value)?;
                self.bytes.push(0);
            } else {
                for ch in value.chars().chain(std::iter::once('\0')) {
                    self.bytes.write_u32::<LittleEndian>(ch as u32)?;
                }
            }
            self.offsets[index].insert(value, offset);
        }
        paired.then(|| self.write_aux_placeholder()).transpose()
    }

    fn write_rtid_payload(&mut self, value: &Rtid) -> Result<()> {
        match value {
            Rtid::Null => self.bytes.write_u8(0)?,
            Rtid::Uid {
                group: 0,
                id: 0,
                obj: 0,
                name: None,
            } if self.china => {
                self.bytes.write_u8(0)?;
            }
            Rtid::Uid {
                group,
                id,
                obj,
                name,
            } => {
                if let Some(name) = name {
                    self.bytes.write_u8(2)?;
                    write_utf8_string_payload(&mut self.bytes, name)?;
                } else {
                    self.bytes.write_u8(1)?;
                }
                self.bytes.write_varint(*group)?;
                self.bytes.write_varint(*id)?;
                self.bytes.write_u32::<LittleEndian>(*obj)?;
            }
            Rtid::Raw { name, parent } => {
                self.bytes.write_u8(3)?;
                let parent = if self.china && parent.is_empty() {
                    "."
                } else {
                    parent
                };
                write_utf8_string_payload(&mut self.bytes, parent)?;
                write_utf8_string_payload(&mut self.bytes, name)?;
            }
        }
        Ok(())
    }

    fn write_block_data(&mut self, data: &[u8]) -> Result<()> {
        let len = u32::try_from(data.len())
            .map_err(|_| Error::InvalidBinaryBlob("Compact binary length exceeds u32".into()))?;
        self.bytes.write_u32::<LittleEndian>(len)?;
        self.bytes.write_all(data)?;
        Ok(())
    }

    fn write_array(&mut self, values: &'a [Value]) -> Result<()> {
        self.write_u8_tag(RtonTag::CompactArrayBegin)?;
        self.write_u8_tag(RtonTag::ArrayCapacity)?;
        let capacity = self.capacities.next().copied().unwrap_or(values.len());
        let unused = capacity
            .checked_sub(values.len())
            .ok_or(Error::ArrayOverflow)?;
        self.spare_slots = self
            .spare_slots
            .checked_sub(unused)
            .ok_or(Error::ArrayOverflow)?;
        self.bytes.write_u32::<LittleEndian>(
            u32::try_from(capacity).map_err(|_| Error::ArrayOverflow)?,
        )?;
        let table_offset = self.bytes.len();
        let end = capacity
            .checked_add(1)
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(table_offset))
            .filter(|&n| n < u32::MAX as usize)
            .ok_or(Error::ArrayOverflow)?;
        self.bytes
            .try_reserve(end - table_offset)
            .map_err(|_| Error::ArrayOverflow)?;
        self.bytes.resize(end, 0);

        for (idx, value) in values.iter().enumerate() {
            let element_offset = self.position_u32()?;
            self.patch_u32(table_offset + idx * 4, element_offset);
            self.write_value(value)?;
        }

        self.write_u8_tag(RtonTag::ArrayEnd)?;
        let end_offset = self.position_u32()?;
        self.patch_u32(table_offset + values.len() * 4, end_offset);
        Ok(())
    }

    fn write_object(&mut self, entries: &'a [(String, Value)]) -> Result<()> {
        self.write_u8_tag(RtonTag::CompactObjectBegin)?;
        for (key, value) in entries {
            let aux_offset = self.write_string(key, true)?;
            self.write_value(value)?;
            if let Some(aux_offset) = aux_offset {
                self.patch_u32(aux_offset, self.position_u32()?);
            }
        }
        self.write_u8_tag(RtonTag::ObjectEnd)?;
        Ok(())
    }

    fn write_value(&mut self, value: &'a Value) -> Result<()> {
        match value {
            Value::Null => {
                self.write_u8_tag(RtonTag::CompactRtid)?;
                self.bytes.write_u8(0)?;
            }
            Value::Bool(value) => {
                self.write_u8_tag(RtonTag::CompactBoolean)?;
                self.bytes.write_u8(u8::from(*value))?;
            }
            Value::Int8(value) => {
                self.write_u8_tag(RtonTag::I8)?;
                self.bytes.write_i8(*value)?;
            }
            Value::UInt8(value) => {
                self.write_u8_tag(RtonTag::U8)?;
                self.bytes.write_u8(*value)?;
            }
            Value::Int16(value) => {
                self.write_u8_tag(RtonTag::I16)?;
                self.bytes.write_i16::<LittleEndian>(*value)?;
            }
            Value::UInt16(value) => {
                self.write_u8_tag(RtonTag::U16)?;
                self.bytes.write_u16::<LittleEndian>(*value)?;
            }
            Value::Int32(value) | Value::VarIntI32(crate::varint::VarInt(value)) => {
                self.write_u8_tag(RtonTag::I32)?;
                self.bytes.write_i32::<LittleEndian>(*value)?;
            }
            Value::UInt32(value) | Value::VarIntU32(crate::varint::VarInt(value)) => {
                self.write_u8_tag(RtonTag::U32)?;
                self.bytes.write_u32::<LittleEndian>(*value)?;
            }
            Value::Int64(value) | Value::VarIntI64(crate::varint::VarInt(value)) => {
                self.write_u8_tag(RtonTag::I64)?;
                self.bytes.write_i64::<LittleEndian>(*value)?;
            }
            Value::UInt64(value) | Value::VarIntU64(crate::varint::VarInt(value)) => {
                self.write_u8_tag(RtonTag::U64)?;
                self.bytes.write_u64::<LittleEndian>(*value)?;
            }
            Value::Float(value) => {
                self.write_u8_tag(RtonTag::F32)?;
                self.bytes.write_f32::<LittleEndian>(*value)?;
            }
            Value::Double(value) => {
                self.write_u8_tag(RtonTag::F64)?;
                self.bytes.write_f64::<LittleEndian>(*value)?;
            }
            Value::String(value) => {
                self.write_string(value, false)?;
            }
            Value::Binary(blob) => {
                self.write_u8_tag(RtonTag::CompactBinaryBlob)?;
                self.write_compact_string(Cow::Owned(crate::binary::hex(&blob.0)), false, false)?;
                self.write_block_data(&blob.0)?;
            }
            Value::BinaryField(field) => {
                self.write_u8_tag(RtonTag::CompactBinaryBlob)?;
                if let Some(description) = &field.description {
                    if !fits_latin1_string(description) {
                        return Err(Error::InvalidBinaryBlob(
                            "Description must be Latin-1".into(),
                        ));
                    }
                    self.write_compact_string(Cow::Borrowed(description), false, false)?;
                } else {
                    BinaryField::check_opaque_tag(field.marker)?;
                    self.bytes.write_u8(field.marker)?;
                }
                self.write_block_data(&field.data.0)?;
            }
            Value::Rtid(value) => {
                self.write_u8_tag(RtonTag::CompactRtid)?;
                self.write_rtid_payload(value)?;
            }
            Value::Array(values) => self.write_array(values)?,
            Value::Object(entries) => self.write_object(entries)?,
        }
        Ok(())
    }
}
