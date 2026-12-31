//! Dynamic RTON value tree.
//!
//! [`Value`] is useful when the RTON schema is unknown or when object order and
//! duplicate keys need to be preserved. It can be serialized through
//! `serde_rton` for binary output and through human-readable Serde formats such
//! as `serde_json` for debugging or text editing.
//!
//! Text follows the client’s number and string conventions. Binary input
//! retains the types carried by the RTON tags.

use crate::binary::{BinaryBlob, BinaryField};
use crate::rtid::Rtid;
use crate::varint::VarInt;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::ser::{self, SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::fmt;
use std::str::FromStr;

/// Schema-less RTON data model.
///
/// Objects are stored as ordered key-value pairs rather than a map. This matches
/// PvZ2's order-sensitive object streams and allows duplicate keys to survive
/// `serde_json` serialization.
///
/// Text input uses the PvZ2 rules for integer widths, floating-point precision,
/// RTID values and binary blocks. Object keys stay literal strings.
///
/// ```
/// use serde_rton::{BinaryBlob, Value};
/// let text = r#"{"k":1,"k":1.5,"data":"$BINARY(\"FF\", 1)"}"#;
/// let tree: Value = serde_json::from_str(text).unwrap();
/// assert_eq!(tree, Value::Object(vec![
///     ("k".into(), Value::Int32(1)),
///     ("k".into(), Value::Float(1.5)),
///     ("data".into(), Value::Binary(BinaryBlob(vec![0xff]))),
/// ]));
/// assert_eq!(serde_json::to_string(&tree).unwrap(), text);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Semantic null value.
    ///
    /// In binary RTON this is written as the RTID-null form. In `serde_json`,
    /// this serializes as `null`. A JSON `null` decodes to `Rtid::Null`.
    Null,
    /// Boolean value.
    Bool(bool),
    /// Signed 8-bit integer.
    Int8(i8),
    /// Unsigned 8-bit integer.
    UInt8(u8),
    /// Signed 16-bit integer.
    Int16(i16),
    /// Unsigned 16-bit integer.
    UInt16(u16),
    /// Signed 32-bit integer.
    Int32(i32),
    /// Unsigned 32-bit integer.
    UInt32(u32),
    /// Signed 64-bit integer.
    Int64(i64),
    /// Unsigned 64-bit integer.
    UInt64(u64),
    /// Signed 32-bit value that should use the signed VarInt tag when written
    /// to binary RTON.
    VarIntI32(VarInt<i32>),
    /// Unsigned 32-bit value that should use the unsigned VarInt tag when
    /// written to binary RTON.
    VarIntU32(VarInt<u32>),
    /// Signed 64-bit value that should use the signed VarInt tag when written
    /// to binary RTON.
    VarIntI64(VarInt<i64>),
    /// Unsigned 64-bit value that should use the unsigned VarInt tag when
    /// written to binary RTON.
    VarIntU64(VarInt<u64>),
    /// 32-bit floating point value.
    Float(f32),
    /// 64-bit floating point value.
    Double(f64),
    /// String value.
    String(String),
    /// Binary blob value.
    Binary(BinaryBlob),
    /// Block with a nonstandard marker, description or Indexed subtag.
    BinaryField(Box<BinaryField>),
    /// RtDb object reference.
    Rtid(Rtid),
    /// Ordered array.
    Array(Vec<Value>),
    /// Ordered object entries.
    ///
    /// Duplicate keys are preserved.
    Object(Vec<(String, Value)>),
}

impl Value {
    /// Select by value even when a parser such as TOML reports positive integers as signed.
    pub fn from_text_i64(value: i64) -> Self {
        match u64::try_from(value) {
            Ok(n) => Self::from_text_u64(n),
            Err(_) => i32::try_from(value).map_or(Self::Int64(value), Self::Int32),
        }
    }

    /// Use `Int32` for small non-negative literals, then `UInt32` or `UInt64`.
    pub fn from_text_u64(value: u64) -> Self {
        match i32::try_from(value) {
            Ok(n) => Self::Int32(n),
            Err(_) => u32::try_from(value).map_or(Self::UInt64(value), Self::UInt32),
        }
    }

    /// Choose single precision only when conversion to f32 and back is exact.
    pub fn from_text_f64(value: f64) -> Self {
        let narrow = value as f32;
        if value.is_finite() && f64::from(narrow) == value {
            Self::Float(narrow)
        } else {
            Self::Double(value)
        }
    }
}

impl Serialize for Value {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: ser::Serializer,
    {
        match self {
            Value::Null => serializer.serialize_none(),
            Value::Bool(b) => serializer.serialize_bool(*b),
            Value::Int8(v) => serializer.serialize_i8(*v),
            Value::UInt8(v) => serializer.serialize_u8(*v),
            Value::Int16(v) => serializer.serialize_i16(*v),
            Value::UInt16(v) => serializer.serialize_u16(*v),
            Value::Int32(v) => serializer.serialize_i32(*v),
            Value::UInt32(v) => serializer.serialize_u32(*v),
            Value::Int64(v) => serializer.serialize_i64(*v),
            Value::UInt64(v) => serializer.serialize_u64(*v),
            Value::VarIntI32(v) => {
                if serializer.is_human_readable() {
                    serializer.serialize_i32(v.0)
                } else {
                    v.serialize(serializer)
                }
            }
            Value::VarIntU32(v) => {
                if serializer.is_human_readable() {
                    serializer.serialize_u32(v.0)
                } else {
                    v.serialize(serializer)
                }
            }
            Value::VarIntI64(v) => {
                if serializer.is_human_readable() {
                    serializer.serialize_i64(v.0)
                } else {
                    v.serialize(serializer)
                }
            }
            Value::VarIntU64(v) => {
                if serializer.is_human_readable() {
                    serializer.serialize_u64(v.0)
                } else {
                    v.serialize(serializer)
                }
            }
            Value::Float(f) => serializer.serialize_f32(*f),
            Value::Double(d) => serializer.serialize_f64(*d),
            Value::String(s) => serializer.serialize_str(s),
            Value::BinaryField(field) => field.serialize(serializer),
            Value::Binary(b) => {
                if serializer.is_human_readable() {
                    serializer.serialize_str(&b.to_string())
                } else {
                    b.serialize(serializer)
                }
            }
            Value::Rtid(rtid) => rtid.serialize(serializer),
            Value::Array(vec) => {
                let mut seq = serializer.serialize_seq(Some(vec.len()))?;
                for element in vec {
                    seq.serialize_element(element)?;
                }
                seq.end()
            }
            Value::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        if deserializer.is_human_readable() {
            Input::Text(None).deserialize(deserializer)
        } else {
            Input::Binary.deserialize(deserializer)
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Input<'a> {
    Binary,
    // Record handle syntax at the value token, before any file interpretation.
    Text(Option<&'a Cell<bool>>),
}

impl<'de> DeserializeSeed<'de> for Input<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        match self {
            Self::Binary => d.deserialize_newtype_struct(crate::de::TYPED_VALUE, self),
            Self::Text(_) => d.deserialize_any(self),
        }
    }
}

impl<'de> Visitor<'de> for Input<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("any valid RTON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i8<E>(self, value: i8) -> Result<Self::Value, E> {
        Ok(Value::Int8(value))
    }

    fn visit_u8<E>(self, value: u8) -> Result<Self::Value, E> {
        Ok(Value::UInt8(value))
    }

    fn visit_i16<E>(self, value: i16) -> Result<Self::Value, E> {
        Ok(Value::Int16(value))
    }

    fn visit_u16<E>(self, value: u16) -> Result<Self::Value, E> {
        Ok(Value::UInt16(value))
    }

    fn visit_i32<E>(self, value: i32) -> Result<Self::Value, E> {
        Ok(Value::Int32(value))
    }

    fn visit_u32<E>(self, value: u32) -> Result<Self::Value, E> {
        Ok(Value::UInt32(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(match self {
            Self::Binary => Value::Int64(value),
            Self::Text(_) => Value::from_text_i64(value),
        })
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(match self {
            Self::Binary => Value::UInt64(value),
            Self::Text(_) => Value::from_text_u64(value),
        })
    }

    fn visit_f32<E>(self, value: f32) -> Result<Self::Value, E> {
        Ok(Value::Float(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(match self {
            Self::Binary => Value::Double(value),
            Self::Text(_) => Value::from_text_f64(value),
        })
    }

    fn visit_newtype_struct<D: de::Deserializer<'de>>(self, fields: D) -> Result<Value, D::Error> {
        crate::de::payload::decode(fields)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        self.visit_string(value.to_owned())
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        let Self::Text(saw_runtime_handle_syntax) = self else {
            return Ok(Value::String(value));
        };
        if value.starts_with("RTID(")
            && let Ok(id) = Rtid::from_str(&value)
        {
            if let Some(saw_runtime_handle_syntax) = saw_runtime_handle_syntax
                && value.starts_with("RTID(:")
                && value.parse::<crate::RuntimeHandle>().is_ok()
            {
                saw_runtime_handle_syntax.set(true);
            }
            return Ok(Value::Rtid(id));
        }
        if value.starts_with("$BINARY(") {
            if let Ok(blob) = BinaryBlob::from_str(&value) {
                return Ok(Value::Binary(blob));
            }
            if let Ok(field) = BinaryField::from_str(&value) {
                return Ok(Value::BinaryField(Box::new(field)));
            }
        }
        Ok(Value::String(value))
    }

    fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Binary(BinaryBlob(v.to_vec())))
    }

    fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Binary(BinaryBlob(v)))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Rtid(Rtid::Null))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Rtid(Rtid::Null))
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        self.deserialize(deserializer)
    }

    fn visit_seq<V>(self, mut visitor: V) -> Result<Self::Value, V::Error>
    where
        V: SeqAccess<'de>,
    {
        let mut vec = Vec::new();
        while let Some(elem) = visitor.next_element_seed(self)? {
            vec.push(elem);
        }
        Ok(Value::Array(vec))
    }

    fn visit_map<V>(self, mut visitor: V) -> Result<Self::Value, V::Error>
    where
        V: MapAccess<'de>,
    {
        let mut entries = Vec::new();
        while let Some(key) = visitor.next_key()? {
            let value = visitor.next_value_seed(self)?;
            entries.push((key, value));
        }
        Ok(Value::Object(entries))
    }
}
