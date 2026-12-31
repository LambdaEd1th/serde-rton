//! Serde adapter for the JSON conventions used by the PvZ2 client.

use std::borrow::Borrow;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Value, value::Input};

/// Read PvZ2 text with client number selection and binary block recognition.
/// RTIDs use the same client spelling as ordinary [`Value`] and [`Rtid`](crate::Rtid).
/// Objects keep their entry order and repeated names.
///
/// ```
/// use serde_rton::{Pvz2, Value};
/// let json = r#"{"k":1,"k":1.5,"id":"RTID(12.34.0000abcd@.)"}"#;
/// let Pvz2(tree) = serde_json::from_str::<Pvz2<Value>>(json).unwrap();
/// assert_eq!(serde_json::to_string(&Pvz2(&tree)).unwrap(), json);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pvz2<T>(pub T);

impl<T: Borrow<Value>> Serialize for Pvz2<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.borrow().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Pvz2<Value> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            serde::de::DeserializeSeed::deserialize(Input::Pvz2(None), deserializer).map(Self)
        } else {
            Value::deserialize(deserializer).map(Self)
        }
    }
}

impl Value {
    /// Choose a signed client integer whenever it fits, preserving larger inputs.
    pub fn from_pvz2_i64(value: i64) -> Self {
        i32::try_from(value).map_or(Self::Int64(value), Self::Int32)
    }

    /// JSON parsers commonly deliver non-negative literals through `visit_u64`.
    pub fn from_pvz2_u64(value: u64) -> Self {
        match i32::try_from(value) {
            Ok(n) => Self::Int32(n),
            Err(_) => u32::try_from(value).map_or(Self::UInt64(value), Self::UInt32),
        }
    }

    /// Choose single precision only when conversion to f32 and back is exact.
    pub fn from_pvz2_f64(value: f64) -> Self {
        let narrow = value as f32;
        if value.is_finite() && f64::from(narrow) == value {
            Self::Float(narrow)
        } else {
            Self::Double(value)
        }
    }
}
