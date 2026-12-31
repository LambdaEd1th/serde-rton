//! RTID value parsing and serialization.

use crate::error::Error;
use serde::de::{self, Visitor};
use serde::ser::{self, SerializeTuple};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Resource type identifier used by PvZ2 RTON.
///
/// The binary RTON representation uses tag `0x83` for non-null RTIDs and
/// `0x84` for RTID-null. Human-readable serializers emit RTIDs as strings such
/// as `RTID(0)`, `RTID(id.group.obj@name)`, or `RTID(name@parent)`.
#[derive(Debug, Clone, PartialEq)]
pub enum Rtid {
    /// RTID zero / null.
    Null,
    /// Text uses id.group.obj@name. The wire stores the group before the id.
    Uid {
        /// RTID group.
        group: u64,
        /// RTID id.
        id: u64,
        /// RTID object component.
        obj: u32,
        /// Optional RTID name.
        name: Option<String>,
    },
    /// Format: name@parent
    Raw {
        /// Raw RTID name.
        name: String,
        /// Raw RTID parent.
        parent: String,
    },
}

impl Rtid {
    /// Client JSON uses decimal ID and group numbers, a hexadecimal object
    /// component and `@.` for an unnamed UID.
    pub fn to_pvz2_string(&self) -> String {
        self.to_string()
    }

    /// Parse the client spelling, including the unnamed UID sentinel.
    pub fn from_pvz2_str(text: &str) -> Result<Self, Error> {
        let mut rtid = Self::from_runtime_str(text)?;
        if let Self::Uid { name, .. } = &mut rtid
            && name.as_deref() == Some(".")
        {
            *name = None;
        }
        Ok(rtid)
    }

    /// The runtime protocol shortens unnamed UIDs and prints their object
    /// number in decimal when present.
    pub fn to_runtime_string(&self) -> String {
        match self {
            Self::Uid {
                id,
                group,
                obj: 0,
                name: None,
            } => format!("RTID(:{id}.{group})"),
            Self::Uid {
                id,
                group,
                obj,
                name: None,
            } => format!("RTID(:{id}.{group}@{obj})"),
            Self::Uid {
                id,
                group,
                obj,
                name: Some(name),
            } => {
                format!("RTID({id}.{group}.{obj:08x}@{name})")
            }
            _ => self.to_string(),
        }
    }

    /// Parse a runtime identifier. A full UID uses decimal `id.group` and
    /// a hexadecimal object. A short UID has the form `:id.group` or
    /// `:id.group@obj`. Raw names are not guessed to be hexadecimal numbers.
    pub fn from_runtime_str(text: &str) -> Result<Self, Error> {
        let inner = text
            .strip_prefix("RTID(")
            .and_then(|s| s.strip_suffix(')'))
            .filter(|s| !s.contains('\n'))
            .ok_or_else(|| Error::InvalidRtid("Expected RTID(...)".into()))?;
        if inner == "0" {
            return Ok(Self::Null);
        }
        let (name, parent) = match inner.split_once('@') {
            Some((name, parent)) => (name, Some(parent)),
            None => (inner, None),
        };
        if let Some(short) = name.strip_prefix(':')
            && let Some((id, group)) = decimal_pair(short)
            && parent.is_none_or(decimal)
        {
            return Ok(Self::Uid {
                id: id.parse()?,
                group: group.parse()?,
                obj: parent.map(str::parse).transpose()?.unwrap_or(0),
                name: None,
            });
        }
        let parent = parent.ok_or_else(|| Error::InvalidRtid("Missing @parent".into()))?;
        if let Some((pair, obj)) = name.rsplit_once('.')
            && let Some((id, group)) = decimal_pair(pair)
            && !obj.is_empty()
            && obj.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(Self::Uid {
                id: id.parse()?,
                group: group.parse()?,
                obj: u32::from_str_radix(obj, 16)?,
                name: (!parent.is_empty()).then(|| parent.to_owned()),
            });
        }
        if name.is_empty() || parent.contains('@') {
            return Err(Error::InvalidRtid("Expected name@parent".into()));
        }
        Ok(Self::Raw {
            name: name.to_owned(),
            parent: parent.to_owned(),
        })
    }
}

fn decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn decimal_pair(pair: &str) -> Option<(&str, &str)> {
    let (id, group) = pair.split_once('.')?;
    (decimal(id) && decimal(group)).then_some((id, group))
}

impl fmt::Display for Rtid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("RTID(0)"),
            Self::Uid {
                group,
                id,
                obj,
                name,
            } => {
                let parent = name.as_deref().filter(|s| !s.is_empty()).unwrap_or(".");
                write!(f, "RTID({id}.{group}.{obj:08x}@{parent})")
            }
            Self::Raw { name, parent } => write!(f, "RTID({name}@{parent})"),
        }
    }
}

impl FromStr for Rtid {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::from_pvz2_str(text)
    }
}

impl Serialize for Rtid {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: ser::Serializer,
    {
        if serializer.is_human_readable() {
            return serializer.collect_str(self);
        }
        match self {
            Rtid::Null => serializer.serialize_unit_variant("RTID", 0x84, "Zero"),
            _ => serializer.serialize_newtype_struct("RTID", &RtidBody(self)),
        }
    }
}

impl<'de> Deserialize<'de> for Rtid {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        struct RtidVisitor;

        impl<'de> Visitor<'de> for RtidVisitor {
            type Value = Rtid;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("an RTID string")
            }

            fn visit_newtype_struct<D: de::Deserializer<'de>>(
                self,
                fields: D,
            ) -> Result<Rtid, D::Error> {
                crate::de::rtid::decode(fields)
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Rtid::from_str(value).map_err(E::custom)
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                self.visit_str(&value)
            }
        }

        if deserializer.is_human_readable() {
            deserializer.deserialize_string(RtidVisitor)
        } else {
            deserializer.deserialize_newtype_struct(crate::de::TYPED_VALUE, RtidVisitor)
        }
    }
}

struct RtidBody<'a>(&'a Rtid);

impl Serialize for RtidBody<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: ser::Serializer,
    {
        match self.0 {
            Rtid::Null => serializer.serialize_unit_variant("RTID", 0x84, "Zero"),
            Rtid::Uid {
                group,
                id,
                obj,
                name,
            } => {
                if let Some(name) = name {
                    let mut tup = serializer.serialize_tuple(5)?;
                    tup.serialize_element(&OverrideByte(2))?;
                    tup.serialize_element(name)?;
                    tup.serialize_element(group)?;
                    tup.serialize_element(id)?;
                    tup.serialize_element(obj)?;
                    tup.end()
                } else {
                    let mut tup = serializer.serialize_tuple(4)?;
                    tup.serialize_element(&OverrideByte(1))?;
                    tup.serialize_element(group)?;
                    tup.serialize_element(id)?;
                    tup.serialize_element(obj)?;
                    tup.end()
                }
            }
            Rtid::Raw { name, parent } => {
                let mut tup = serializer.serialize_tuple(3)?;
                tup.serialize_element(&OverrideByte(3))?;
                // Raw IDs are parent first on the wire, name first in text.
                tup.serialize_element(parent)?;
                tup.serialize_element(name)?;
                tup.end()
            }
        }
    }
}

struct OverrideByte(u8);
impl Serialize for OverrideByte {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: ser::Serializer,
    {
        serializer.serialize_unit_variant("OverrideByte", self.0 as u32, "")
    }
}
