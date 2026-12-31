//! RTON deserialization.
//!
//! The primary entry points are [`from_bytes`] and [`from_reader`]. They accept
//! Standard RTON and Indexed RTON according to the version in the file header.

mod array;
pub(crate) mod payload;
pub(crate) mod rtid;
mod wide;

use crate::china::Issue;
use crate::frame::FrameLayout;
pub use wide::preview_wide_string;
use wide::read_wide_string;

// Private Serde handshake. Generic string visitors keep the text projection.
pub(crate) const TYPED_VALUE: &str = "$serde_rton::Value";

use byteorder::{LittleEndian, ReadBytesExt};
use integer_encoding::VarIntReader;
use serde::de::{self, DeserializeOwned};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

use crate::error::{Error, Result};
use crate::tags::{FILE_FOOTER, RtidPayloadTag, RtonTag};
use crate::{BinaryBlob, BinaryField, FileVersion};

/// Serde deserializer for RTON streams.
///
/// Most callers should use [`from_bytes`] or [`from_reader`] instead of
/// constructing this type directly. Direct construction expects the caller to
/// handle the file header and footer themselves.
pub struct Deserializer<'de, R> {
    reader: R,
    standard_latin1_strings_by_index: Vec<String>,
    standard_wide_strings_by_index: Vec<String>,
    indexed_latin1_strings_by_offset: HashMap<u32, String>,
    indexed_utf32_strings_by_offset: HashMap<u32, String>,
    is_root: bool,
    version: FileVersion,
    pending_tag: Option<u8>,
    frame_start: u64,
    layout: Option<FrameLayout>,
    phantom: std::marker::PhantomData<&'de ()>,
}

impl<'de, R: Read> Deserializer<'de, R> {
    /// Creates a deserializer over an already-positioned reader.
    ///
    /// This does not consume or validate the `RTON` file header. Use
    /// [`from_reader`] for whole-file deserialization.
    pub fn new(reader: R) -> Self {
        Deserializer {
            reader,
            standard_latin1_strings_by_index: Vec::new(),
            standard_wide_strings_by_index: Vec::new(),
            indexed_latin1_strings_by_offset: HashMap::new(),
            indexed_utf32_strings_by_offset: HashMap::new(),
            is_root: true,
            version: FileVersion::Standard,
            pending_tag: None,
            frame_start: 0,
            layout: None,
            phantom: std::marker::PhantomData,
        }
    }
}

macro_rules! read_primitive {
    ($reader:expr, $read_fn:ident) => {
        $reader.$read_fn::<LittleEndian>().map_err(Error::Io)?
    };
}

fn read_payload<R: Read>(reader: &mut R, count: u64) -> Result<Vec<u8>> {
    let bytes = if count <= 64 * 1024 {
        let mut bytes = vec![0; count as usize];
        reader.read_exact(&mut bytes)?;
        bytes
    } else {
        // Do not reserve a large declared length until the data arrives.
        let mut bytes = Vec::new();
        reader.take(count).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != count {
            return Err(Error::Io(std::io::ErrorKind::UnexpectedEof.into()));
        }
        bytes
    };
    Ok(bytes)
}

fn read_latin1_string<R: Read>(reader: &mut R, byte_len: u64) -> Result<String> {
    let bytes = read_payload(reader, byte_len)?;
    if bytes.is_ascii() {
        return Ok(String::from_utf8(bytes)?);
    }
    Ok(bytes.into_iter().map(char::from).collect())
}

fn read_latin1_string_payload<R: Read>(reader: &mut R) -> Result<String> {
    let byte_len: u64 = reader.read_varint()?;
    read_latin1_string(reader, byte_len)
}

fn read_rtid_utf8_string<R: Read>(reader: &mut R) -> Result<String> {
    let wire_unit_count: u64 = reader.read_varint()?;
    let _declared_byte_len: u64 = reader.read_varint()?;
    wide::decode(reader, wire_unit_count, false).map(|(text, _)| text)
}

fn validate_footer<R: Read>(reader: &mut R) -> Result<()> {
    let mut footer = [0u8; 4];
    match reader.read_exact(&mut footer) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(Error::InvalidFooter);
        }
        Err(err) => return Err(Error::Io(err)),
    }

    if footer != FILE_FOOTER {
        return Err(Error::InvalidFooter);
    }

    Ok(())
}

/// Deserializes a complete RTON byte slice into `T`.
///
/// The input must include the file header and `DONE` footer. Trailing bytes
/// after the footer are ignored, matching the lenient PvZ2 reader behavior.
pub fn from_bytes<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    from_reader(std::io::Cursor::new(bytes))
}

/// Deserializes a complete RTON stream into `T`.
///
/// Indexed offsets are relative to the reader position at entry. On success,
/// the reader is positioned just after `DONE`, leaving any suffix untouched.
pub fn from_reader<R: Read + Seek, T: DeserializeOwned>(reader: R) -> Result<T> {
    read_frame(reader, false).map(|(value, _, _)| value)
}

pub(crate) fn read_frame<R: Read + Seek, T: DeserializeOwned>(
    mut reader: R,
    capture_layout: bool,
) -> Result<(T, FileVersion, FrameLayout)> {
    let start = reader.stream_position()?;
    let mut header = [0; 8];
    reader.read_exact(&mut header)?;
    let version = FileVersion::from_header(&header)?;
    let mut de = Deserializer::new(reader);
    de.frame_start = start;
    de.layout = capture_layout.then(FrameLayout::default);
    de.version = version;
    let value = T::deserialize(&mut de)?;
    validate_footer(&mut de.reader)?;
    Ok((value, version, de.layout.unwrap_or_default()))
}

impl<'de, R: Read + Seek> Deserializer<'de, R> {
    fn record_first_layout_issue(&mut self, issue: impl FnOnce(u64) -> Issue) -> Result<()> {
        if self.version == FileVersion::Standard
            && let Some(layout) = &mut self.layout
            && layout.issue.is_none()
        {
            let at = self.reader.stream_position()? - self.frame_start - 1;
            layout.issue = Some(issue(at));
        }
        Ok(())
    }

    fn read_wide(&mut self) -> Result<String> {
        let wire_unit_count: u64 = self.reader.read_varint()?;
        let declared_byte_len: u64 = self.reader.read_varint()?;
        let (text, bytes_consumed) = read_wide_string(&mut self.reader, wire_unit_count)?;
        if declared_byte_len != bytes_consumed {
            self.record_first_layout_issue(|end| Issue::WideByteLengthMismatch {
                offset: end + 1 - bytes_consumed,
                declared: declared_byte_len,
                actual: bytes_consumed,
            })?;
        }
        Ok(text)
    }

    fn peek_tag(&mut self) -> Result<u8> {
        if let Some(tag) = self.pending_tag {
            return Ok(tag);
        }
        let tag = self.reader.read_u8()?;
        self.pending_tag = Some(tag);
        Ok(tag)
    }

    fn take_tag(&mut self) -> Result<u8> {
        match self.pending_tag.take() {
            Some(tag) => Ok(tag),
            None => Ok(self.reader.read_u8()?),
        }
    }

    fn frame_position(&mut self) -> Result<u32> {
        self.reader
            .stream_position()?
            .checked_sub(self.frame_start + u64::from(self.pending_tag.is_some()))
            .and_then(|pos| u32::try_from(pos).ok())
            .ok_or_else(|| Error::Message("Indexed RTON offset exceeds u32".into()))
    }

    fn read_indexed_latin1_string_definition(
        &mut self,
        has_value_end_offset: bool,
    ) -> Result<String> {
        let byte_len = self.reader.read_u32::<LittleEndian>()?;
        let data_offset = self.frame_position()?;
        let mut s = read_latin1_string(&mut self.reader, u64::from(byte_len))?;
        if s.ends_with('\0') {
            s.pop();
        }
        self.indexed_latin1_strings_by_offset
            .insert(data_offset, s.clone());

        if has_value_end_offset {
            let _value_end_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_indexed_latin1_string_reference(
        &mut self,
        has_value_end_offset: bool,
    ) -> Result<String> {
        let offset = self.reader.read_u32::<LittleEndian>()?;
        let s = self
            .indexed_latin1_strings_by_offset
            .get(&offset)
            .ok_or(Error::UnknownStringOffset { offset })?
            .clone();

        if has_value_end_offset {
            let _value_end_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_indexed_utf32_string_definition(
        &mut self,
        has_value_end_offset: bool,
    ) -> Result<String> {
        let byte_len = self.reader.read_u32::<LittleEndian>()?;
        if byte_len % 4 != 0 {
            return Err(Error::InvalidUtf32ByteLength { byte_len });
        }

        let data_offset = self.frame_position()?;
        let codepoint_count = byte_len / 4;
        let mut s = String::new();
        for index in 0..codepoint_count {
            let codepoint = self.reader.read_u32::<LittleEndian>()?;
            if codepoint == 0 && index + 1 == codepoint_count {
                break;
            }
            let ch = char::from_u32(codepoint).ok_or_else(|| {
                Error::Message(format!("Invalid indexed UTF-32 codepoint: {codepoint:#x}"))
            })?;
            s.push(ch);
        }

        self.indexed_utf32_strings_by_offset
            .insert(data_offset, s.clone());

        if has_value_end_offset {
            let _value_end_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_indexed_utf32_string_reference(
        &mut self,
        has_value_end_offset: bool,
    ) -> Result<String> {
        let offset = self.reader.read_u32::<LittleEndian>()?;
        let s = self
            .indexed_utf32_strings_by_offset
            .get(&offset)
            .ok_or(Error::UnknownStringOffset { offset })?
            .clone();

        if has_value_end_offset {
            let _value_end_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_binary_field(&mut self, indexed: bool) -> Result<BinaryField> {
        use crate::binary::BinaryMetadata;
        let marker_or_description_tag = self.reader.read_u8()?;
        let (metadata, byte_len) = if indexed {
            let metadata = match RtonTag::try_from(marker_or_description_tag) {
                Ok(RtonTag::IndexedLatin1StringDefinition) => BinaryMetadata::Described {
                    standard_marker: 0,
                    description: self.read_indexed_latin1_string_definition(false)?,
                },
                Ok(RtonTag::IndexedLatin1StringReference) => BinaryMetadata::Described {
                    standard_marker: 0,
                    description: self.read_indexed_latin1_string_reference(false)?,
                },
                _ => BinaryMetadata::OpaqueIndexed {
                    tag: marker_or_description_tag,
                },
            };
            (metadata, u64::from(self.reader.read_u32::<LittleEndian>()?))
        } else {
            let description = read_latin1_string_payload(&mut self.reader)?;
            (
                BinaryMetadata::Described {
                    standard_marker: marker_or_description_tag,
                    description,
                },
                self.reader.read_varint::<u64>()?,
            )
        };
        Ok(BinaryField {
            metadata,
            data: BinaryBlob(read_payload(&mut self.reader, byte_len)?),
        })
    }
}

impl<'de, R: Read + Seek> Deserializer<'de, R> {
    fn read_value<V>(&mut self, visitor: V, typed: bool) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        if self.is_root {
            self.is_root = false;
            let version = self.version;
            if version.root_members_offset(self.peek_tag()?)? == 9 {
                self.take_tag()?;
            }
            return visitor.visit_map(RtonMapAccess::new(self));
        }
        let tag_byte = self.take_tag()?;
        let tag = RtonTag::try_from(tag_byte).map_err(|_| Error::UnknownTag(tag_byte))?;

        if let Some(layout) = &mut self.layout {
            layout.record(tag);
        }

        match tag {
            RtonTag::BooleanFalse => visitor.visit_bool(false),
            RtonTag::BooleanTrue => visitor.visit_bool(true),
            RtonTag::StringAsterisk => visitor.visit_str("*"),

            RtonTag::I8Zero => visitor.visit_i8(0),
            RtonTag::U8Zero => visitor.visit_u8(0),
            RtonTag::I16Zero => visitor.visit_i16(0),
            RtonTag::U16Zero => visitor.visit_u16(0),
            RtonTag::I32Zero => visitor.visit_i32(0),
            RtonTag::U32Zero => visitor.visit_u32(0),
            RtonTag::I64Zero => visitor.visit_i64(0),
            RtonTag::U64Zero => visitor.visit_u64(0),

            RtonTag::I8 => visitor.visit_i8(self.reader.read_i8()?),
            RtonTag::U8 => visitor.visit_u8(self.reader.read_u8()?),
            RtonTag::I16 => visitor.visit_i16(read_primitive!(self.reader, read_i16)),
            RtonTag::U16 => visitor.visit_u16(read_primitive!(self.reader, read_u16)),
            RtonTag::I32 => visitor.visit_i32(read_primitive!(self.reader, read_i32)),
            RtonTag::U32 => visitor.visit_u32(read_primitive!(self.reader, read_u32)),
            RtonTag::I64 => visitor.visit_i64(read_primitive!(self.reader, read_i64)),
            RtonTag::U64 => visitor.visit_u64(read_primitive!(self.reader, read_u64)),

            RtonTag::I32RawVarInt => {
                let value = self.reader.read_varint::<u32>()?;
                if let Ok(value) = i32::try_from(value) {
                    visitor.visit_i32(value)
                } else {
                    if let Some(layout) = &mut self.layout {
                        layout.record_promoted_raw_varint();
                    }
                    visitor.visit_u32(value)
                }
            }
            RtonTag::U32VarInt => visitor.visit_u32(self.reader.read_varint::<u32>()?),
            RtonTag::I64RawVarInt => {
                let value = self.reader.read_varint::<u64>()?;
                if let Ok(value) = i64::try_from(value) {
                    visitor.visit_i64(value)
                } else {
                    if let Some(layout) = &mut self.layout {
                        layout.record_promoted_raw_varint();
                    }
                    visitor.visit_u64(value)
                }
            }
            RtonTag::U64VarInt => visitor.visit_u64(self.reader.read_varint::<u64>()?),
            RtonTag::I32ZigZagVarInt => visitor.visit_i32(self.reader.read_varint::<i32>()?),
            RtonTag::I64ZigZagVarInt => visitor.visit_i64(self.reader.read_varint::<i64>()?),

            RtonTag::F32 => visitor.visit_f32(read_primitive!(self.reader, read_f32)),
            RtonTag::F32Zero => visitor.visit_f32(0.0),
            RtonTag::F64 => visitor.visit_f64(read_primitive!(self.reader, read_f64)),
            RtonTag::F64Zero => visitor.visit_f64(0.0),

            RtonTag::StringLatin1Direct => {
                visitor.visit_string(read_latin1_string_payload(&mut self.reader)?)
            }
            RtonTag::StringLatin1Definition => {
                let s = read_latin1_string_payload(&mut self.reader)?;
                self.standard_latin1_strings_by_index.push(s.clone());
                visitor.visit_string(s)
            }
            RtonTag::StringLatin1Reference | RtonTag::StringWideReference => {
                let table = if tag == RtonTag::StringLatin1Reference {
                    &self.standard_latin1_strings_by_index
                } else {
                    &self.standard_wide_strings_by_index
                };
                let index: u64 = self.reader.read_varint()?;
                let text = usize::try_from(index)
                    .ok()
                    .and_then(|i| table.get(i))
                    .ok_or(Error::UnknownStringIndex { index })?;
                visitor.visit_string(text.clone())
            }

            RtonTag::StringWideDirect => {
                let s = self.read_wide()?;
                visitor.visit_string(s)
            }
            RtonTag::StringWideDefinition => {
                let s = self.read_wide()?;
                self.standard_wide_strings_by_index.push(s.clone());
                visitor.visit_string(s)
            }

            RtonTag::BinaryBlob | RtonTag::IndexedBinaryBlob => {
                let field = self.read_binary_field(tag == RtonTag::IndexedBinaryBlob)?;
                if typed && !field.has_default_metadata() {
                    payload::visit_field(field, visitor)
                } else {
                    visitor.visit_byte_buf(field.data.0)
                }
            }

            RtonTag::Rtid | RtonTag::IndexedRtid | RtonTag::RtidNull => {
                rtid::visit(&mut self.reader, tag, typed, visitor)
            }

            RtonTag::ArrayBegin => self.read_array(false, visitor),
            RtonTag::IndexedArrayBegin => self.read_array(true, visitor),
            RtonTag::ObjectBegin | RtonTag::IndexedObjectBegin => {
                visitor.visit_map(RtonMapAccess::new(self))
            }

            RtonTag::IndexedBoolean => {
                let b = self.reader.read_u8()?;
                visitor.visit_bool(b != 0)
            }

            RtonTag::IndexedLatin1StringDefinition => {
                let s = self.read_indexed_latin1_string_definition(false)?;
                visitor.visit_string(s)
            }
            RtonTag::IndexedLatin1StringReference => {
                let s = self.read_indexed_latin1_string_reference(false)?;
                visitor.visit_string(s)
            }
            RtonTag::IndexedUtf32StringDefinition => {
                let s = self.read_indexed_utf32_string_definition(false)?;
                visitor.visit_string(s)
            }
            RtonTag::IndexedUtf32StringReference => {
                let s = self.read_indexed_utf32_string_reference(false)?;
                visitor.visit_string(s)
            }
            RtonTag::IndexedLatin1StringDefinitionWithValueEndOffset => {
                let s = self.read_indexed_latin1_string_definition(true)?;
                visitor.visit_string(s)
            }
            RtonTag::IndexedLatin1StringReferenceWithValueEndOffset => {
                let s = self.read_indexed_latin1_string_reference(true)?;
                visitor.visit_string(s)
            }
            RtonTag::IndexedUtf32StringDefinitionWithValueEndOffset => {
                let s = self.read_indexed_utf32_string_definition(true)?;
                visitor.visit_string(s)
            }
            RtonTag::IndexedUtf32StringReferenceWithValueEndOffset => {
                let s = self.read_indexed_utf32_string_reference(true)?;
                visitor.visit_string(s)
            }
            _ => Err(Error::UnknownTag(tag_byte)),
        }
    }
}

// Macro to generate simple forwarding deserialize methods
macro_rules! forward_to_deserialize_any {
    ($($method:ident),* $(,)?) => {
        $(
            fn $method<V>(self, visitor: V) -> Result<V::Value>
            where
                V: de::Visitor<'de>,
            {
                self.deserialize_any(visitor)
            }
        )*
    };
}

impl<'de, R: Read + Seek> de::Deserializer<'de> for &mut Deserializer<'de, R> {
    type Error = Error;
    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V: de::Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.read_value(visitor, false)
    }

    forward_to_deserialize_any! {
        deserialize_bool,
        deserialize_i8, deserialize_i16, deserialize_i32, deserialize_i64,
        deserialize_u8, deserialize_u16, deserialize_u32, deserialize_u64,
        deserialize_f32, deserialize_f64,
        deserialize_char, deserialize_str, deserialize_string,
        deserialize_bytes, deserialize_byte_buf,
        deserialize_unit, deserialize_seq, deserialize_map,
        deserialize_identifier, deserialize_ignored_any,
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        if self.is_root {
            // A frame always starts with an object, even for Option<T>.
            return visitor.visit_some(self);
        }
        // PvZ2 represents JSON null as RtidNull (0x84).  The indexed
        // transcode path rewrites that as IndexedRtid + Null (0xBA 0x00).
        let tag = self.peek_tag()?;
        if tag == RtonTag::RtidNull as u8 {
            self.take_tag()?;
            return visitor.visit_none();
        }
        if tag == RtonTag::Rtid as u8 || tag == RtonTag::IndexedRtid as u8 {
            if self.reader.read_u8()? == RtidPayloadTag::Null as u8 {
                self.take_tag()?;
                return visitor.visit_none();
            }
            self.reader.seek(SeekFrom::Current(-1))?;
        }
        visitor.visit_some(self)
    }

    fn deserialize_unit_struct<V>(self, _name: &'static str, visitor: V) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_newtype_struct<V>(self, name: &'static str, visitor: V) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        if name == TYPED_VALUE {
            self.read_value(visitor, true)
        } else {
            visitor.visit_newtype_struct(self)
        }
    }

    fn deserialize_tuple<V>(self, _len: usize, visitor: V) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_tuple_struct<V>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_struct<V>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value>
    where
        V: de::Visitor<'de>,
    {
        Err(Error::Message(
            "RTON does not support enum deserialization".into(),
        ))
    }
}

struct RtonMapAccess<'a, 'de, R> {
    de: &'a mut Deserializer<'de, R>,
}
impl<'a, 'de, R: Read + Seek> RtonMapAccess<'a, 'de, R> {
    fn new(de: &'a mut Deserializer<'de, R>) -> Self {
        Self { de }
    }
}
impl<'de, 'a, R: Read + Seek> de::MapAccess<'de> for RtonMapAccess<'a, 'de, R> {
    type Error = Error;
    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>>
    where
        K: de::DeserializeSeed<'de>,
    {
        let tag = self.de.peek_tag()?;
        if tag == RtonTag::ObjectEnd as u8 {
            self.de.take_tag()?;
            return Ok(None);
        }
        // Check before dispatching to Serde. String visitors can also receive
        // text projections of RTIDs, which are legal only in value position.
        if !self.de.version.is_key_tag(tag) {
            let offset = self.de.reader.stream_position()? - self.de.frame_start - 1;
            return Err(Error::InvalidKey { offset, tag });
        }
        seed.deserialize(&mut *self.de).map(Some)
    }
    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value>
    where
        V: de::DeserializeSeed<'de>,
    {
        seed.deserialize(&mut *self.de)
    }
}
