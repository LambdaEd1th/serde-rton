//! Indexed output is buffered so that offsets can be patched in place.
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write;

use byteorder::{LittleEndian, WriteBytesExt};
use integer_encoding::VarIntWriter;

use super::{fits_latin1_string, write_latin1, write_utf8_string_payload};
use crate::{
    Error, Result, Rtid, RtidPayloadTag, RtonTag, Value,
    binary::BinaryMetadata,
    frame::{FrameLayout, StringStyle, array_table_end},
    tags::{FILE_FOOTER, FILE_HEADER, INDEXED_FILE_VERSION},
};

/// Serialize a [`Value`] as Indexed RTON for runtime access.
///
/// This writes [`INDEXED_FILE_VERSION`] and tags `0xB0`–`0xBC`. The original
/// standard tag choices may change. For an unedited frame with spare array
/// capacity, use [`transcode_to_indexed`] instead.
pub fn to_indexed_bytes(value: &Value) -> Result<Vec<u8>> {
    encode(value, &FrameLayout::default(), 0, false)
}

/// Serialize a semantic [`Value`] as Indexed RTON into `writer`.
pub fn to_indexed_writer<W: Write>(mut writer: W, value: &Value) -> Result<()> {
    writer.write_all(&to_indexed_bytes(value)?)?;
    Ok(())
}

/// Convert a complete frame to Indexed RTON, preserving spare array capacity.
/// Unused offsets are limited to the larger of 64 MiB and the input size.
/// Use [`to_indexed_bytes`] instead after editing the value tree. A plain
/// [`Value::Array`] represents its elements and has no capacity metadata.
pub fn transcode_to_indexed(bytes: &[u8]) -> Result<Vec<u8>> {
    decode_and_index(bytes).map(|(_, indexed)| indexed)
}

/// Decode the source once and return both its value tree and Indexed RTON bytes.
/// The same spare capacity limit as [`transcode_to_indexed`] applies.
/// The returned tree represents the source. See [`Frame::to_indexed`](crate::Frame::to_indexed)
/// for the signed interpretation of high-bit raw VarInts in the output.
pub fn decode_and_index(bytes: &[u8]) -> Result<(Value, Vec<u8>)> {
    let frame = crate::Frame::from_bytes(bytes)?;
    let indexed = frame.to_indexed()?;
    Ok((frame.into_value(), indexed))
}

pub(crate) fn encode(
    value: &Value,
    layout: &FrameLayout,
    remaining_spare_slot_budget: usize,
    apply_client_rtid_rules: bool,
) -> Result<Vec<u8>> {
    let mut writer = IndexedRtonWriter {
        bytes: Vec::new(),
        string_data_offsets: Default::default(),
        styles: layout.styles.iter(),
        apply_client_rtid_rules,
        array_capacities: layout.array_capacities.iter(),
        remaining_promoted_ordinals: &layout.promoted_raw_varint_ordinals,
        next_u32_u64_ordinal: 0,
        remaining_spare_slot_budget,
    };
    writer.write_header()?;
    writer.write_value(value)?;
    writer.write_footer()?;
    Ok(writer.bytes)
}

struct IndexedRtonWriter<'a> {
    bytes: Vec<u8>,
    string_data_offsets: [HashMap<Cow<'a, str>, u32>; 2],
    styles: std::slice::Iter<'a, StringStyle>,
    apply_client_rtid_rules: bool,
    // Captured in pre-order and used only while transcoding the exact tree.
    array_capacities: std::slice::Iter<'a, usize>,
    remaining_promoted_ordinals: &'a [usize],
    next_u32_u64_ordinal: usize,
    remaining_spare_slot_budget: usize,
}

impl<'a> IndexedRtonWriter<'a> {
    fn write_header(&mut self) -> Result<()> {
        self.bytes.write_all(FILE_HEADER)?;
        self.bytes.write_u32::<LittleEndian>(INDEXED_FILE_VERSION)?;
        Ok(())
    }

    fn write_footer(&mut self) -> Result<()> {
        self.bytes.write_all(FILE_FOOTER)?;
        Ok(())
    }

    fn position_u32(&self) -> Result<u32> {
        u32::try_from(self.bytes.len())
            .map_err(|_| Error::Message("Indexed RTON exceeds u32".into()))
    }

    fn patch_u32(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_tag(&mut self, tag: RtonTag) -> Result<()> {
        self.bytes.write_u8(tag as u8)?;
        Ok(())
    }

    // The source ordinals count only u32 and u64 values in the decoded tree.
    // A high-bit raw VarInt keeps its bits but uses the client's signed tag.
    fn write_integer_tag_with_source_hint(
        &mut self,
        unsigned_tag: RtonTag,
        signed_tag: RtonTag,
    ) -> Result<()> {
        let Some((&promoted_ordinal, rest)) = self.remaining_promoted_ordinals.split_first() else {
            return self.write_tag(unsigned_tag);
        };
        let promoted = self.next_u32_u64_ordinal == promoted_ordinal;
        self.next_u32_u64_ordinal += 1;
        if promoted {
            self.remaining_promoted_ordinals = rest;
            self.write_tag(signed_tag)
        } else {
            self.write_tag(unsigned_tag)
        }
    }

    fn reserve_value_end_patch(&mut self) -> Result<usize> {
        let patch_pos = self.bytes.len();
        self.bytes.write_u32::<LittleEndian>(0)?;
        Ok(patch_pos)
    }

    fn write_string(&mut self, text: &'a str, is_object_key: bool) -> Result<Option<usize>> {
        let style = self.styles.next().copied().unwrap_or_default();
        let use_utf32 = style.forces_wide() || !fits_latin1_string(text);
        self.write_indexed_string(Cow::Borrowed(text), is_object_key, use_utf32)
    }

    fn write_indexed_string(
        &mut self,
        value: Cow<'a, str>,
        is_object_key: bool,
        use_utf32: bool,
    ) -> Result<Option<usize>> {
        use RtonTag::*;
        let table_index = usize::from(use_utf32);
        let existing_data_offset = self.string_data_offsets[table_index]
            .get(value.as_ref())
            .copied();
        let latin1 = !use_utf32;
        self.write_tag(
            match (latin1, is_object_key, existing_data_offset.is_some()) {
                (true, false, false) => IndexedLatin1StringDefinition,
                (true, false, true) => IndexedLatin1StringReference,
                (true, true, false) => IndexedLatin1StringDefinitionWithValueEndOffset,
                (true, true, true) => IndexedLatin1StringReferenceWithValueEndOffset,
                (false, false, false) => IndexedUtf32StringDefinition,
                (false, false, true) => IndexedUtf32StringReference,
                (false, true, false) => IndexedUtf32StringDefinitionWithValueEndOffset,
                (false, true, true) => IndexedUtf32StringReferenceWithValueEndOffset,
            },
        )?;
        if let Some(data_offset) = existing_data_offset {
            self.bytes.write_u32::<LittleEndian>(data_offset)?;
        } else {
            let byte_len = u32::try_from(value.chars().count())
                .ok()
                .and_then(|n| n.checked_add(1))
                .and_then(|n| n.checked_mul(if latin1 { 1 } else { 4 }))
                .ok_or_else(|| Error::Message("Indexed string length exceeds u32".into()))?;
            self.bytes.write_u32::<LittleEndian>(byte_len)?;
            let data_offset = self.position_u32()?;
            if latin1 {
                write_latin1(&mut self.bytes, &value)?;
                self.bytes.push(0);
            } else {
                for ch in value.chars().chain(std::iter::once('\0')) {
                    self.bytes.write_u32::<LittleEndian>(ch as u32)?;
                }
            }
            self.string_data_offsets[table_index].insert(value, data_offset);
        }
        is_object_key
            .then(|| self.reserve_value_end_patch())
            .transpose()
    }

    fn write_rtid_payload(&mut self, value: &Rtid) -> Result<()> {
        if self.apply_client_rtid_rules && value.is_zero_uid_without_table_name() {
            self.bytes.write_u8(RtidPayloadTag::Null as u8)?;
            return Ok(());
        }
        self.bytes.write_u8(value.payload_tag() as u8)?;
        match value {
            Rtid::Null => {}
            Rtid::Uid {
                generation,
                slot,
                stamp,
                table_name,
            } => {
                if let Some(table) = table_name {
                    write_utf8_string_payload(&mut self.bytes, table)?;
                }
                self.bytes.write_varint(*slot)?;
                self.bytes.write_varint(*generation)?;
                self.bytes.write_u32::<LittleEndian>(*stamp)?;
            }
            Rtid::Alias { alias, table } => {
                let table = if self.apply_client_rtid_rules && table.is_empty() {
                    "."
                } else {
                    table
                };
                write_utf8_string_payload(&mut self.bytes, table)?;
                write_utf8_string_payload(&mut self.bytes, alias)?;
            }
        }
        Ok(())
    }

    fn write_block_data(&mut self, data: &[u8]) -> Result<()> {
        let len = u32::try_from(data.len())
            .map_err(|_| Error::InvalidBinaryBlob("Indexed binary length exceeds u32".into()))?;
        self.bytes.write_u32::<LittleEndian>(len)?;
        self.bytes.write_all(data)?;
        Ok(())
    }

    fn write_array(&mut self, values: &'a [Value]) -> Result<()> {
        self.write_tag(RtonTag::IndexedArrayBegin)?;
        self.write_tag(RtonTag::ArrayCapacity)?;
        let capacity = self
            .array_capacities
            .next()
            .copied()
            .unwrap_or(values.len());
        let unused = capacity
            .checked_sub(values.len())
            .ok_or(Error::ArrayCapacityExceeded)?;
        let capacity = u32::try_from(capacity).map_err(|_| Error::ArrayCapacityOutOfRange)?;
        self.bytes.write_u32::<LittleEndian>(capacity)?;
        let table_offset = self.position_u32()?;
        let table_end = array_table_end(table_offset, capacity)? as usize;
        let table_offset = table_offset as usize;
        self.remaining_spare_slot_budget = self
            .remaining_spare_slot_budget
            .checked_sub(unused)
            .ok_or(Error::ArraySpareSlotBudgetExceeded)?;
        self.bytes
            .try_reserve(table_end - table_offset)
            .map_err(Error::ArrayAllocationFailed)?;
        self.bytes.resize(table_end, 0);

        for (idx, value) in values.iter().enumerate() {
            let element_offset = self.position_u32()?;
            self.patch_u32(table_offset + idx * 4, element_offset);
            self.write_value(value)?;
        }

        self.write_tag(RtonTag::ArrayEnd)?;
        let end_offset = self.position_u32()?;
        self.patch_u32(table_offset + values.len() * 4, end_offset);
        Ok(())
    }

    fn write_object(&mut self, entries: &'a [(String, Value)]) -> Result<()> {
        self.write_tag(RtonTag::IndexedObjectBegin)?;
        for (key, value) in entries {
            let value_end_patch_pos = self.write_string(key, true)?;
            self.write_value(value)?;
            if let Some(value_end_patch_pos) = value_end_patch_pos {
                self.patch_u32(value_end_patch_pos, self.position_u32()?);
            }
        }
        self.write_tag(RtonTag::ObjectEnd)?;
        Ok(())
    }

    fn write_value(&mut self, value: &'a Value) -> Result<()> {
        match value {
            Value::Null => {
                self.write_tag(RtonTag::IndexedRtid)?;
                self.bytes.write_u8(0)?;
            }
            Value::Bool(value) => {
                self.write_tag(RtonTag::IndexedBoolean)?;
                self.bytes.write_u8(u8::from(*value))?;
            }
            Value::Int8(value) => {
                self.write_tag(RtonTag::I8)?;
                self.bytes.write_i8(*value)?;
            }
            Value::UInt8(value) => {
                self.write_tag(RtonTag::U8)?;
                self.bytes.write_u8(*value)?;
            }
            Value::Int16(value) => {
                self.write_tag(RtonTag::I16)?;
                self.bytes.write_i16::<LittleEndian>(*value)?;
            }
            Value::UInt16(value) => {
                self.write_tag(RtonTag::U16)?;
                self.bytes.write_u16::<LittleEndian>(*value)?;
            }
            Value::Int32(value) | Value::VarIntI32(crate::varint::VarInt(value)) => {
                self.write_tag(RtonTag::I32)?;
                self.bytes.write_i32::<LittleEndian>(*value)?;
            }
            Value::UInt32(value) | Value::VarIntU32(crate::varint::VarInt(value)) => {
                self.write_integer_tag_with_source_hint(RtonTag::U32, RtonTag::I32)?;
                self.bytes.write_u32::<LittleEndian>(*value)?;
            }
            Value::Int64(value) | Value::VarIntI64(crate::varint::VarInt(value)) => {
                self.write_tag(RtonTag::I64)?;
                self.bytes.write_i64::<LittleEndian>(*value)?;
            }
            Value::UInt64(value) | Value::VarIntU64(crate::varint::VarInt(value)) => {
                self.write_integer_tag_with_source_hint(RtonTag::U64, RtonTag::I64)?;
                self.bytes.write_u64::<LittleEndian>(*value)?;
            }
            Value::Float(value) => {
                self.write_tag(RtonTag::F32)?;
                self.bytes.write_f32::<LittleEndian>(*value)?;
            }
            Value::Double(value) => {
                self.write_tag(RtonTag::F64)?;
                self.bytes.write_f64::<LittleEndian>(*value)?;
            }
            Value::String(value) => {
                self.write_string(value, false)?;
            }
            Value::Binary(blob) => {
                self.write_tag(RtonTag::IndexedBinaryBlob)?;
                self.write_indexed_string(Cow::Owned(crate::binary::hex(&blob.0)), false, false)?;
                self.write_block_data(&blob.0)?;
            }
            Value::BinaryField(field) => {
                self.write_tag(RtonTag::IndexedBinaryBlob)?;
                match &field.metadata {
                    BinaryMetadata::Described { description, .. } => {
                        self.write_indexed_string(Cow::Borrowed(description), false, false)?;
                    }
                    BinaryMetadata::OpaqueIndexed { tag } => self.bytes.write_u8(*tag)?,
                }
                self.write_block_data(&field.data.0)?;
            }
            Value::Rtid(value) => {
                self.write_tag(RtonTag::IndexedRtid)?;
                self.write_rtid_payload(value)?;
            }
            Value::Array(values) => self.write_array(values)?,
            Value::Object(entries) => self.write_object(entries)?,
        }
        Ok(())
    }
}
