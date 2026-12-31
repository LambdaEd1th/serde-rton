//! RTON serialization.
//!
//! [`to_bytes`] and [`to_writer`] write standard RTON files. [`to_compact_bytes`]
//! and [`to_compact_writer`] write PvZ2's compact runtime RTON form from a
//! semantic [`crate::Value`] tree.

use byteorder::{LittleEndian, WriteBytesExt};
use integer_encoding::VarIntWriter;
use serde::{Serialize, ser};
use std::collections::HashMap;
use std::io::Write;

use crate::error::{Error, Result};
use crate::tags::{FILE_FOOTER, FILE_HEADER, RtonTag, STANDARD_FILE_VERSION};
pub(crate) mod compact;
mod key;
use crate::frame::Style;
pub use compact::{decode_and_compact, to_compact_bytes, to_compact_writer, transcode_to_compact};

// === Helper Functions for String Writing ===

fn fits_latin1_string(s: &str) -> bool {
    s.chars().all(|ch| (ch as u32) <= 0xff)
}

fn write_latin1_string_payload<W: Write>(writer: &mut W, s: &str) -> Result<()> {
    writer.write_varint(s.chars().count() as u64)?;
    write_latin1(writer, s)
}

fn write_latin1<W: Write>(writer: &mut W, s: &str) -> Result<()> {
    if s.is_ascii() {
        writer.write_all(s.as_bytes())?;
    } else {
        for ch in s.chars() {
            writer.write_u8(ch as u8)?;
        }
    }
    Ok(())
}

fn write_utf8_string_payload<W: Write>(writer: &mut W, s: &str) -> Result<()> {
    writer.write_varint(s.chars().count() as u64)?;
    writer.write_varint(s.len() as u64)?;
    writer.write_all(s.as_bytes())?;
    Ok(())
}

fn varint_len_u32(mut value: u32) -> usize {
    let mut len = 1;
    while value > 0x7f {
        value >>= 7;
        len += 1;
    }
    len
}

fn varint_len_u64(mut value: u64) -> usize {
    let mut len = 1;
    while value > 0x7f {
        value >>= 7;
        len += 1;
    }
    len
}

fn zigzag_i32(value: i32) -> u32 {
    ((value as u32) << 1) ^ ((value >> 31) as u32)
}

fn zigzag_i64(value: i64) -> u64 {
    ((value as u64) << 1) ^ ((value >> 63) as u64)
}

// === Helper Functions for Header/Footer ===

fn write_header<W: Write>(writer: &mut W) -> Result<()> {
    writer.write_all(FILE_HEADER)?;
    writer.write_u32::<LittleEndian>(STANDARD_FILE_VERSION)?;
    Ok(())
}

fn write_footer<W: Write>(writer: &mut W) -> Result<()> {
    writer.write_all(FILE_FOOTER)?;
    Ok(())
}

// === Serializer Implementation ===

#[derive(PartialEq, Clone, Copy)]
enum PendingVarInt {
    None,
    I32,
    U32,
    I64,
    U64,
}

#[derive(PartialEq, Clone, Copy)]
enum Inline {
    None,
    Rtid,
    Binary,
}

/// Serde serializer for standard RTON streams.
///
/// Most callers should use [`to_bytes`] or [`to_writer`]. Direct construction is
/// useful only when integrating with custom framing; it does not write the RTON
/// file header or footer by itself.
pub struct Serializer<W> {
    writer: W,
    standard_latin1_indices_by_string: HashMap<String, u32>,
    next_standard_latin1_string_index: u32,
    standard_utf8_indices_by_string: HashMap<String, u32>,
    next_standard_utf8_string_index: u32,
    is_root: bool,
    pending_varint: PendingVarInt,
    inline: Inline,
    pending_direct_str: bool,
    styles: std::vec::IntoIter<Style>,
}

impl<W: Write> Serializer<W> {
    /// Creates a serializer over an already-positioned writer.
    ///
    /// Use [`to_writer`] when serializing a complete RTON file.
    pub fn new(writer: W) -> Self {
        Serializer {
            writer,
            standard_latin1_indices_by_string: HashMap::new(),
            next_standard_latin1_string_index: 0,
            standard_utf8_indices_by_string: HashMap::new(),
            next_standard_utf8_string_index: 0,
            is_root: true,
            pending_varint: PendingVarInt::None,
            inline: Inline::None,
            pending_direct_str: false,
            styles: Vec::new().into_iter(),
        }
    }

    fn write_interned_string(&mut self, v: &str, wide: bool) -> Result<()> {
        if !wide && fits_latin1_string(v) {
            if let Some(&idx) = self.standard_latin1_indices_by_string.get(v) {
                self.writer.write_u8(RtonTag::StringLatin1Reference as u8)?;
                self.writer.write_varint(idx as u64)?;
            } else {
                self.writer
                    .write_u8(RtonTag::StringLatin1Definition as u8)?;
                write_latin1_string_payload(&mut self.writer, v)?;
                self.standard_latin1_indices_by_string
                    .insert(v.to_string(), self.next_standard_latin1_string_index);
                self.next_standard_latin1_string_index += 1;
            }
        } else if let Some(&idx) = self.standard_utf8_indices_by_string.get(v) {
            self.writer.write_u8(RtonTag::StringUtf8Reference as u8)?;
            self.writer.write_varint(idx as u64)?;
        } else {
            self.writer.write_u8(RtonTag::StringUtf8Definition as u8)?;
            write_utf8_string_payload(&mut self.writer, v)?;
            self.standard_utf8_indices_by_string
                .insert(v.to_string(), self.next_standard_utf8_string_index);
            self.next_standard_utf8_string_index += 1;
        }
        Ok(())
    }

    /// Write a string directly (tags 0x81/0x82) without interning.
    /// This matches PvZ2's direct-string path (`arg3 == 0` in
    /// `sub_1024e76bc` / `sub_1024e77cc`).
    fn write_direct_string(&mut self, v: &str, wide: bool) -> Result<()> {
        if !wide && fits_latin1_string(v) {
            self.writer.write_u8(RtonTag::StringLatin1Direct as u8)?;
            write_latin1_string_payload(&mut self.writer, v)?;
        } else {
            self.writer.write_u8(RtonTag::StringUtf8Direct as u8)?;
            write_utf8_string_payload(&mut self.writer, v)?;
        }
        Ok(())
    }
}

/// Serializes `value` to a complete standard RTON file in memory.
///
/// The returned bytes include the `RTON` header, version word, encoded payload,
/// and `DONE` footer.
pub fn to_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    to_writer(&mut data, value)?;
    Ok(data)
}

/// Serializes `value` as a complete standard RTON file into `writer`.
///
/// Strings are interned by default using `StringLatin1Definition` /
/// `StringUtf8Definition` and their reference tags. Wrap strings in
/// [`crate::DirectStr`] to force direct string tags instead.
pub fn to_writer<W: Write, T: Serialize>(mut writer: W, value: &T) -> Result<()> {
    write_frame(&mut writer, value, Vec::new())
}

pub(crate) fn encode_edited(value: &crate::Value, styles: Vec<Style>) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    write_frame(&mut data, value, styles)?;
    Ok(data)
}

fn write_frame<W: Write, T: Serialize>(
    writer: &mut W,
    value: &T,
    styles: Vec<Style>,
) -> Result<()> {
    write_header(writer)?;
    let mut serializer = Serializer::new(&mut *writer);
    serializer.styles = styles.into_iter();
    value.serialize(&mut serializer)?;
    write_footer(writer)
}

impl<W: Write> ser::Serializer for &mut Serializer<W> {
    type Ok = ();
    type Error = Error;

    type SerializeSeq = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = ser::Impossible<(), Error>;
    type SerializeTupleVariant = ser::Impossible<(), Error>;
    type SerializeStructVariant = ser::Impossible<(), Error>;

    fn is_human_readable(&self) -> bool {
        false
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<()> {
        match name {
            "RTID" | crate::binary::FIELD => {
                let (tag, mode) = if name == "RTID" {
                    (RtonTag::Rtid, Inline::Rtid)
                } else {
                    (RtonTag::BinaryBlob, Inline::Binary)
                };
                self.writer.write_u8(tag as u8)?;
                let previous = std::mem::replace(&mut self.inline, mode);
                let result = value.serialize(&mut *self);
                self.inline = previous;
                result
            }
            "VarIntI32" => {
                self.pending_varint = PendingVarInt::I32;
                value.serialize(&mut *self)?;
                self.pending_varint = PendingVarInt::None;
                Ok(())
            }
            "VarIntU32" => {
                self.pending_varint = PendingVarInt::U32;
                value.serialize(&mut *self)?;
                self.pending_varint = PendingVarInt::None;
                Ok(())
            }
            "VarIntI64" => {
                self.pending_varint = PendingVarInt::I64;
                value.serialize(&mut *self)?;
                self.pending_varint = PendingVarInt::None;
                Ok(())
            }
            "VarIntU64" => {
                self.pending_varint = PendingVarInt::U64;
                value.serialize(&mut *self)?;
                self.pending_varint = PendingVarInt::None;
                Ok(())
            }
            "DirectStr" => {
                self.pending_direct_str = true;
                let result = value.serialize(&mut *self);
                self.pending_direct_str = false;
                result
            }
            _ => value.serialize(self),
        }
    }

    fn serialize_i32(self, v: i32) -> Result<()> {
        if self.pending_varint == PendingVarInt::I32 {
            self.writer.write_u8(RtonTag::ZigZagVarInt32 as u8)?;
            self.writer.write_varint(v)?;
            return Ok(());
        }
        if v == 0 {
            self.writer.write_u8(RtonTag::I32Zero as u8)?;
        } else {
            let raw = v as u32;
            let raw_len = varint_len_u32(raw);
            let zigzag_len = varint_len_u32(zigzag_i32(v));

            if raw_len >= 4 && zigzag_len >= 4 {
                self.writer.write_u8(RtonTag::I32 as u8)?;
                self.writer.write_i32::<LittleEndian>(v)?;
            } else if zigzag_len < raw_len {
                self.writer.write_u8(RtonTag::ZigZagVarInt32 as u8)?;
                self.writer.write_varint(v)?;
            } else {
                self.writer.write_u8(RtonTag::RawVarInt32 as u8)?;
                self.writer.write_varint(raw)?;
            }
        }
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> Result<()> {
        if self.inline == Inline::Rtid {
            self.writer.write_u32::<LittleEndian>(v)?;
            return Ok(());
        }
        if self.pending_varint == PendingVarInt::U32 {
            self.writer.write_u8(RtonTag::UnsignedVarInt32 as u8)?;
            self.writer.write_varint(v)?;
            return Ok(());
        }
        if v == 0 {
            self.writer.write_u8(RtonTag::U32Zero as u8)?;
        } else {
            let raw_len = varint_len_u32(v);
            // Adaptive: use compact varint (0x28) when it saves space,
            // otherwise fixed-width (0x26).  This matches PvZ2's dedicated
            // unsigned writer (verified against ARM64 binary).
            if raw_len >= 4 {
                self.writer.write_u8(RtonTag::U32 as u8)?;
                self.writer.write_u32::<LittleEndian>(v)?;
            } else {
                self.writer.write_u8(RtonTag::UnsignedVarInt32 as u8)?;
                self.writer.write_varint(v)?;
            }
        }
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<()> {
        if self.pending_varint == PendingVarInt::I64 {
            self.writer.write_u8(RtonTag::ZigZagVarInt64 as u8)?;
            self.writer.write_varint(v)?;
            return Ok(());
        }
        if v == 0 {
            self.writer.write_u8(RtonTag::I64Zero as u8)?;
        } else {
            let raw = v as u64;
            let raw_len = varint_len_u64(raw);
            let zigzag_len = varint_len_u64(zigzag_i64(v));

            if raw_len >= 8 && zigzag_len >= 8 {
                self.writer.write_u8(RtonTag::I64 as u8)?;
                self.writer.write_i64::<LittleEndian>(v)?;
            } else if zigzag_len < raw_len {
                self.writer.write_u8(RtonTag::ZigZagVarInt64 as u8)?;
                self.writer.write_varint(v)?;
            } else {
                self.writer.write_u8(RtonTag::RawVarInt64 as u8)?;
                self.writer.write_varint(raw)?;
            }
        }
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<()> {
        if self.inline == Inline::Rtid {
            self.writer.write_varint(v)?;
            return Ok(());
        }
        if self.pending_varint == PendingVarInt::U64 {
            self.writer.write_u8(RtonTag::UnsignedVarInt64 as u8)?;
            self.writer.write_varint(v)?;
            return Ok(());
        }
        if v == 0 {
            self.writer.write_u8(RtonTag::U64Zero as u8)?;
        } else {
            let raw_len = varint_len_u64(v);
            // Adaptive: use compact varint (0x48) when it saves space,
            // otherwise fixed-width (0x46).  Matches PvZ2's dedicated
            // unsigned writer.
            if raw_len >= 8 {
                self.writer.write_u8(RtonTag::U64 as u8)?;
                self.writer.write_u64::<LittleEndian>(v)?;
            } else {
                self.writer.write_u8(RtonTag::UnsignedVarInt64 as u8)?;
                self.writer.write_varint(v)?;
            }
        }
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        name: &'static str,
        variant_index: u32,
        _variant: &'static str,
    ) -> Result<()> {
        if name == "RTID" && variant_index == 0x84 {
            self.writer.write_u8(RtonTag::RtidNull as u8)?;
            return Ok(());
        }
        self.writer.write_u8(variant_index as u8)?;
        Ok(())
    }

    fn serialize_str(self, v: &str) -> Result<()> {
        match self.inline {
            Inline::Rtid => return write_utf8_string_payload(&mut self.writer, v),
            Inline::Binary => {
                if !fits_latin1_string(v) {
                    return Err(Error::InvalidBinaryBlob(
                        "Description must be Latin-1".into(),
                    ));
                }
                return write_latin1_string_payload(&mut self.writer, v);
            }
            Inline::None => {}
        }
        // Keys and already-typed strings are literal. Only explicit RTIDs or
        // the text adapter may interpret "RTID(0)" as a reference.
        let style = self.styles.next().unwrap_or_default();
        if style == Style::Asterisk && v == "*" {
            self.writer.write_u8(RtonTag::StringAsterisk as u8)?;
            Ok(())
        } else if self.pending_direct_str || matches!(style, Style::Direct | Style::DirectWide) {
            self.write_direct_string(v, style.wide())
        } else {
            self.write_interned_string(v, style.wide())
        }
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<()> {
        if self.inline != Inline::Binary {
            self.writer.write_u8(RtonTag::BinaryBlob as u8)?;
            self.writer.write_u8(0)?;
            write_latin1_string_payload(&mut self.writer, &crate::binary::hex(v))?;
        }
        self.writer.write_varint(v.len() as u64)?;
        self.writer.write_all(v)?;
        Ok(())
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple> {
        if self.inline != Inline::None {
            // Inline fields follow their tag without array framing.
            Ok(self)
        } else {
            self.serialize_seq(Some(len))
        }
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq> {
        let count = len.ok_or(Error::UnknownLength)?;
        self.writer.write_u8(RtonTag::ArrayBegin as u8)?;
        self.writer.write_u8(RtonTag::ArrayCapacity as u8)?;
        self.writer.write_varint(count as u64)?;
        Ok(self)
    }

    fn serialize_none(self) -> Result<()> {
        // PvZ2 maps JSON null → RtidNull (0x84), not StringAsterisk (0x02).
        // Hopper: sub_1024ee170 (JSON null) → sub_1024e78dc (RTID writer)
        // confirms that null RTID pointer → tag 0x84.
        self.writer.write_u8(RtonTag::RtidNull as u8)?;
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<()> {
        value.serialize(self)
    }
    fn serialize_bool(self, v: bool) -> Result<()> {
        self.writer.write_u8(if v {
            RtonTag::BooleanTrue as u8
        } else {
            RtonTag::BooleanFalse as u8
        })?;
        Ok(())
    }
    fn serialize_i8(self, v: i8) -> Result<()> {
        if v == 0 {
            self.writer.write_u8(RtonTag::I8Zero as u8)?;
        } else {
            self.writer.write_u8(RtonTag::I8 as u8)?;
            self.writer.write_i8(v)?;
        }
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<()> {
        if self.inline == Inline::Binary {
            self.writer.write_u8(v)?;
        } else if v == 0 {
            self.writer.write_u8(RtonTag::U8Zero as u8)?;
        } else {
            self.writer.write_u8(RtonTag::U8 as u8)?;
            self.writer.write_u8(v)?;
        }
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> Result<()> {
        if v == 0 {
            self.writer.write_u8(RtonTag::I16Zero as u8)?;
        } else {
            self.writer.write_u8(RtonTag::I16 as u8)?;
            self.writer.write_i16::<LittleEndian>(v)?;
        }
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<()> {
        if v == 0 {
            self.writer.write_u8(RtonTag::U16Zero as u8)?;
        } else {
            self.writer.write_u8(RtonTag::U16 as u8)?;
            self.writer.write_u16::<LittleEndian>(v)?;
        }
        Ok(())
    }
    fn serialize_f32(self, v: f32) -> Result<()> {
        if v == 0.0 {
            self.writer.write_u8(RtonTag::F32Zero as u8)?;
        } else {
            self.writer.write_u8(RtonTag::F32 as u8)?;
            self.writer.write_f32::<LittleEndian>(v)?;
        }
        Ok(())
    }
    fn serialize_f64(self, v: f64) -> Result<()> {
        if v == 0.0 {
            self.writer.write_u8(RtonTag::F64Zero as u8)?;
            return Ok(());
        }

        self.writer.write_u8(RtonTag::F64 as u8)?;
        self.writer.write_f64::<LittleEndian>(v)?;
        Ok(())
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap> {
        if self.is_root {
            self.is_root = false;
        } else {
            self.writer.write_u8(RtonTag::ObjectBegin as u8)?;
        }
        Ok(self)
    }
    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeStruct> {
        if self.is_root {
            self.is_root = false;
        } else {
            self.writer.write_u8(RtonTag::ObjectBegin as u8)?;
        }
        Ok(self)
    }
    fn serialize_char(self, _v: char) -> Result<()> {
        Err(Error::Message("char not supported".into()))
    }
    fn serialize_unit(self) -> Result<()> {
        self.serialize_none()
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        self.serialize_none()
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _idx: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<()> {
        Err(Error::Message("enum variants not supported".into()))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        Err(Error::Message("tuple structs not supported".into()))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _idx: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        Err(Error::Message("tuple variants not supported".into()))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _idx: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant> {
        Err(Error::Message("struct variants not supported".into()))
    }
}

impl<W: Write> ser::SerializeSeq for &mut Serializer<W> {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<()> {
        self.writer.write_u8(RtonTag::ArrayEnd as u8)?;
        Ok(())
    }
}
impl<W: Write> ser::SerializeMap for &mut Serializer<W> {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        key.serialize(key::Key(self))
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<()> {
        self.writer.write_u8(RtonTag::ObjectEnd as u8)?;
        Ok(())
    }
}
impl<W: Write> ser::SerializeStruct for &mut Serializer<W> {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        key.serialize(&mut **self)?;
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<()> {
        self.writer.write_u8(RtonTag::ObjectEnd as u8)?;
        Ok(())
    }
}
impl<W: Write> ser::SerializeTuple for &mut Serializer<W> {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<()> {
        if self.inline == Inline::None {
            self.writer.write_u8(RtonTag::ArrayEnd as u8)?;
        }
        Ok(())
    }
}
