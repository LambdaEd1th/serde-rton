//! RTON deserialization.
//!
//! The primary entry points are [`from_bytes`] and [`from_reader`]. They accept
//! standard RTON files and the PvZ2 compact runtime variant when the file header
//! uses the compact version marker.

mod array;
pub(crate) mod rtid;

// Private Serde handshake. Generic string visitors keep the text projection.
pub(crate) const TYPED_VALUE: &str = "$serde_rton::Value";

use byteorder::{LittleEndian, ReadBytesExt};
use integer_encoding::VarIntReader;
use serde::de::{self, DeserializeOwned};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

use crate::FileVersion;
use crate::error::{Error, Result};
use crate::tags::{FILE_FOOTER, RtidPayloadTag, RtonTag};

/// Serde deserializer for RTON streams.
///
/// Most callers should use [`from_bytes`] or [`from_reader`] instead of
/// constructing this type directly. Direct construction expects the caller to
/// handle the file header and footer themselves.
pub struct Deserializer<'de, R> {
    reader: R,
    standard_latin1_strings_by_index: Vec<String>,
    standard_utf8_strings_by_index: Vec<String>,
    compact_latin1_strings_by_offset: HashMap<u32, String>,
    compact_utf32_strings_by_offset: HashMap<u32, String>,
    is_root: bool,
    version: FileVersion,
    pending_tag: Option<u8>,
    frame_start: u64,
    array_capacities: Option<Vec<usize>>,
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
            standard_utf8_strings_by_index: Vec::new(),
            compact_latin1_strings_by_offset: HashMap::new(),
            compact_utf32_strings_by_offset: HashMap::new(),
            is_root: true,
            version: FileVersion::Standard,
            pending_tag: None,
            frame_start: 0,
            array_capacities: None,
            phantom: std::marker::PhantomData,
        }
    }
}

macro_rules! read_primitive {
    ($reader:expr, $read_fn:ident) => {
        $reader.$read_fn::<LittleEndian>().map_err(Error::Io)?
    };
}

fn read_latin1_chars_by_count<R: Read>(reader: &mut R, count: u64) -> Result<String> {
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
    if bytes.is_ascii() {
        return Ok(String::from_utf8(bytes)?);
    }
    Ok(bytes.into_iter().map(char::from).collect())
}

fn read_latin1_string_payload<R: Read>(reader: &mut R) -> Result<String> {
    let char_count: u64 = reader.read_varint()?;
    read_latin1_chars_by_count(reader, char_count)
}

fn read_utf8_chars_by_count<R: Read>(reader: &mut R, count: u64) -> Result<String> {
    let mut s = String::with_capacity(count.min(4096) as usize);
    let mut buf = [0; 4];
    for _ in 0..count {
        buf[0] = reader.read_u8()?;
        let width = match buf[0] {
            0x00..=0x7f => {
                s.push(char::from(buf[0]));
                continue;
            }
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            first => return Err(Error::InvalidUtf8StartByte(first)),
        };
        reader.read_exact(&mut buf[1..width])?;
        match std::str::from_utf8(&buf[..width]) {
            Ok(ch) => s.push_str(ch),
            // Keep the existing owned FromUtf8Error on malformed input.
            Err(_) => s.push_str(&String::from_utf8(buf[..width].to_vec())?),
        }
    }
    Ok(s)
}

fn read_utf8_string_payload<R: Read>(reader: &mut R) -> Result<String> {
    let char_count: u64 = reader.read_varint()?;
    let _byte_len: u64 = reader.read_varint()?;
    read_utf8_chars_by_count(reader, char_count)
}

fn decode_hex_bytes(hex_str: &str) -> Result<Vec<u8>> {
    if !hex_str.is_ascii() {
        return Err(Error::InvalidBinaryBlob("Non-ASCII hex string".into()));
    }
    if !hex_str.len().is_multiple_of(2) {
        return Err(Error::InvalidBinaryBlob(format!(
            "Odd-length hex string: {} characters",
            hex_str.len()
        )));
    }

    let mut bytes = Vec::with_capacity(hex_str.len() / 2);
    for i in (0..hex_str.len()).step_by(2) {
        bytes.push(u8::from_str_radix(&hex_str[i..i + 2], 16)?);
    }

    Ok(bytes)
}

fn skip_blob_raw_payload<R: Seek>(reader: &mut R, len: u64) -> Result<()> {
    let offset = i64::try_from(len)
        .map_err(|_| Error::Message("BinaryBlob raw payload length exceeds i64".into()))?;
    reader.seek(SeekFrom::Current(offset)).map_err(Error::Io)?;
    Ok(())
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
/// Compact offsets are relative to the reader position at entry. On success,
/// the reader is positioned just after `DONE`, leaving any suffix untouched.
pub fn from_reader<R: Read + Seek, T: DeserializeOwned>(reader: R) -> Result<T> {
    read_frame(reader, false).map(|(value, _)| value)
}

pub(crate) fn read_frame<R: Read + Seek, T: DeserializeOwned>(
    mut reader: R,
    capture_arrays: bool,
) -> Result<(T, Vec<usize>)> {
    let start = reader.stream_position()?;
    let mut header = [0; 8];
    reader.read_exact(&mut header)?;
    let version = FileVersion::from_header(&header)?;
    let mut de = Deserializer::new(reader);
    de.frame_start = start;
    de.array_capacities = capture_arrays.then(Vec::new);
    de.version = version;
    let value = T::deserialize(&mut de)?;
    validate_footer(&mut de.reader)?;
    Ok((value, de.array_capacities.unwrap_or_default()))
}

impl<'de, R: Read + Seek> Deserializer<'de, R> {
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
            .ok_or_else(|| Error::Message("Compact RTON offset exceeds u32".into()))
    }

    fn read_compact_latin1_string_definition(&mut self, paired: bool) -> Result<String> {
        let len = self.reader.read_u32::<LittleEndian>()?;
        let data_offset = self.frame_position()?;
        let mut s = read_latin1_chars_by_count(&mut self.reader, u64::from(len))?;
        if s.ends_with('\0') {
            s.pop();
        }
        self.compact_latin1_strings_by_offset
            .insert(data_offset, s.clone());

        if paired {
            let _aux_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_compact_latin1_string_reference(&mut self, paired: bool) -> Result<String> {
        let offset = self.reader.read_u32::<LittleEndian>()?;
        let s = self
            .compact_latin1_strings_by_offset
            .get(&offset)
            .ok_or(Error::RefIndexOutOfBounds)?
            .clone();

        if paired {
            let _aux_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_compact_utf32_string_definition(&mut self, paired: bool) -> Result<String> {
        let byte_len = self.reader.read_u32::<LittleEndian>()?;
        if byte_len % 4 != 0 {
            return Err(Error::StringLengthMismatch {
                expected: byte_len as u64,
                actual: (byte_len / 4 * 4) as u64,
            });
        }

        let data_offset = self.frame_position()?;
        let codepoint_count = byte_len / 4;
        let mut s = String::new();
        let mut terminated = false;
        for _ in 0..codepoint_count {
            let codepoint = self.reader.read_u32::<LittleEndian>()?;
            if codepoint == 0 {
                terminated = true;
                continue;
            }
            if terminated {
                continue;
            }
            let ch = char::from_u32(codepoint).ok_or_else(|| {
                Error::Message(format!("Invalid compact UTF-32 codepoint: {codepoint:#x}"))
            })?;
            s.push(ch);
        }

        self.compact_utf32_strings_by_offset
            .insert(data_offset, s.clone());

        if paired {
            let _aux_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_compact_utf32_string_reference(&mut self, paired: bool) -> Result<String> {
        let offset = self.reader.read_u32::<LittleEndian>()?;
        let s = self
            .compact_utf32_strings_by_offset
            .get(&offset)
            .ok_or(Error::RefIndexOutOfBounds)?
            .clone();

        if paired {
            let _aux_offset = self.reader.read_u32::<LittleEndian>()?;
        }

        Ok(s)
    }

    fn read_compact_binary_blob_hex_string(&mut self) -> Result<Option<String>> {
        let tag_byte = self.reader.read_u8().map_err(Error::Io)?;
        match tag_byte {
            tag if tag == RtonTag::CompactLatin1StringDefinition as u8 => {
                self.read_compact_latin1_string_definition(false).map(Some)
            }
            tag if tag == RtonTag::CompactLatin1StringReference as u8 => {
                self.read_compact_latin1_string_reference(false).map(Some)
            }
            _ => Ok(None),
        }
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
            if version.root_offset(self.peek_tag()?)? == 9 {
                self.take_tag()?;
            }
            return visitor.visit_map(RtonMapAccess::new(self));
        }
        let tag_byte = self.take_tag()?;
        let tag = RtonTag::try_from(tag_byte).map_err(|_| Error::UnknownTag(tag_byte))?;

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

            RtonTag::RawVarInt32 => {
                let value = self.reader.read_varint::<u32>()?;
                if let Ok(value) = i32::try_from(value) {
                    visitor.visit_i32(value)
                } else {
                    visitor.visit_u32(value)
                }
            }
            RtonTag::UnsignedVarInt32 => visitor.visit_u32(self.reader.read_varint::<u32>()?),
            RtonTag::RawVarInt64 => {
                let value = self.reader.read_varint::<u64>()?;
                if let Ok(value) = i64::try_from(value) {
                    visitor.visit_i64(value)
                } else {
                    visitor.visit_u64(value)
                }
            }
            RtonTag::UnsignedVarInt64 => visitor.visit_u64(self.reader.read_varint::<u64>()?),
            RtonTag::ZigZagVarInt32 => visitor.visit_i32(self.reader.read_varint::<i32>()?),
            RtonTag::ZigZagVarInt64 => visitor.visit_i64(self.reader.read_varint::<i64>()?),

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
            RtonTag::StringLatin1Reference => {
                let idx: u64 = self.reader.read_varint()?;
                let s = self
                    .standard_latin1_strings_by_index
                    .get(idx as usize)
                    .ok_or(Error::RefIndexOutOfBounds)?
                    .clone();
                visitor.visit_string(s)
            }

            RtonTag::StringUtf8Direct => {
                let s = read_utf8_string_payload(&mut self.reader)?;
                visitor.visit_string(s)
            }
            RtonTag::StringUtf8Definition => {
                let s = read_utf8_string_payload(&mut self.reader)?;
                self.standard_utf8_strings_by_index.push(s.clone());
                visitor.visit_string(s)
            }
            RtonTag::StringUtf8Reference => {
                let idx: u64 = self.reader.read_varint()?;
                let s = self
                    .standard_utf8_strings_by_index
                    .get(idx as usize)
                    .ok_or(Error::RefIndexOutOfBounds)?
                    .clone();
                visitor.visit_string(s)
            }

            RtonTag::BinaryBlob => {
                let _marker = self.reader.read_u8()?;
                let hex_str = read_latin1_string_payload(&mut self.reader)?;
                let declared_len = self.reader.read_varint::<u64>()?;
                skip_blob_raw_payload(&mut self.reader, declared_len)?;

                visitor.visit_byte_buf(decode_hex_bytes(&hex_str)?)
            }

            RtonTag::Rtid | RtonTag::CompactRtid | RtonTag::RtidNull => {
                rtid::visit(&mut self.reader, tag, typed, visitor)
            }

            RtonTag::ArrayBegin => self.read_array(false, visitor),
            RtonTag::CompactArrayBegin => self.read_array(true, visitor),
            RtonTag::ObjectBegin | RtonTag::CompactObjectBegin => {
                visitor.visit_map(RtonMapAccess::new(self))
            }

            RtonTag::CompactBinaryBlob => {
                let hex_str = self.read_compact_binary_blob_hex_string()?;
                let declared_len = self.reader.read_u32::<LittleEndian>()?;
                skip_blob_raw_payload(&mut self.reader, u64::from(declared_len))?;
                if let Some(hex_str) = hex_str {
                    visitor.visit_byte_buf(decode_hex_bytes(&hex_str)?)
                } else {
                    visitor.visit_string(format!("$BINARY(\"<unknown>\", {declared_len})"))
                }
            }

            RtonTag::CompactBoolean => {
                let b = self.reader.read_u8()?;
                visitor.visit_bool(b != 0)
            }

            RtonTag::CompactLatin1StringDefinition => {
                let s = self.read_compact_latin1_string_definition(false)?;
                visitor.visit_string(s)
            }
            RtonTag::CompactLatin1StringReference => {
                let s = self.read_compact_latin1_string_reference(false)?;
                visitor.visit_string(s)
            }
            RtonTag::CompactUtf32StringDefinition => {
                let s = self.read_compact_utf32_string_definition(false)?;
                visitor.visit_string(s)
            }
            RtonTag::CompactUtf32StringReference => {
                let s = self.read_compact_utf32_string_reference(false)?;
                visitor.visit_string(s)
            }
            RtonTag::CompactLatin1StringDefinitionWithValueOffset => {
                let s = self.read_compact_latin1_string_definition(true)?;
                visitor.visit_string(s)
            }
            RtonTag::CompactLatin1StringReferenceWithValueOffset => {
                let s = self.read_compact_latin1_string_reference(true)?;
                visitor.visit_string(s)
            }
            RtonTag::CompactUtf32StringDefinitionWithValueOffset => {
                let s = self.read_compact_utf32_string_definition(true)?;
                visitor.visit_string(s)
            }
            RtonTag::CompactUtf32StringReferenceWithValueOffset => {
                let s = self.read_compact_utf32_string_reference(true)?;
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
        // PvZ2 represents JSON null as RtidNull (0x84).  The compact
        // transcode path rewrites that as CompactRtid + Null (0xBA 0x00).
        let tag = self.peek_tag()?;
        if tag == RtonTag::RtidNull as u8 {
            self.take_tag()?;
            return visitor.visit_none();
        }
        if tag == RtonTag::CompactRtid as u8 {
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
        if self.de.peek_tag()? == RtonTag::ObjectEnd as u8 {
            self.de.take_tag()?;
            return Ok(None);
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
