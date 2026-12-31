//! Persistent RtDb object references and runtime handle syntax.

mod handle;
pub use handle::RuntimeHandle;

use crate::{Error, RtidPayloadTag, RtonTag};
use serde::de::{self, Visitor};
use serde::ser::{self, SerializeTuple};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Object reference used by PvZ2's RtDb.
///
/// Standard RTON uses `0x83` followed by a payload or `0x84` for null.
/// Indexed RTON uses `0xBA` followed by a payload. Runtime short handles
/// are a separate type, [`RuntimeHandle`], and require live table context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rtid {
    /// No referenced object.
    Null,
    /// Persistent UID, displayed as `RTID(generation.slot.stamp@table)`.
    ///
    /// The names describe automatically generated UIDs. Explicit file UIDs
    /// are independent of live handles. Always preserve all three components.
    Uid {
        /// First decimal component in text, second VarInt on the wire.
        generation: u64,
        /// Second decimal component in text, first VarInt on the wire.
        slot: u64,
        /// Eight hexadecimal digits in text, little-endian u32 on the wire.
        stamp: u32,
        /// An absent field uses the current table (`@.` in text).
        table_name: Option<String>,
    },
    /// Resolve `RTID(alias@table)` by selecting the table, then looking up the alias.
    Alias {
        /// Object alias within the selected table.
        alias: String,
        /// RtDb table name or `.` for the current table.
        table: String,
    },
}

impl Rtid {
    /// Interpret an RTID token using the PvZ2 text import rules.
    ///
    /// A missing or empty table, an incomplete numeric reference, or an
    /// all-zero UID in the current table becomes null. The first digit
    /// selects the UID branch, which reads decimal prefixes. Use
    /// `text.parse::<Rtid>()` to keep ambiguous aliases during editing.
    ///
    /// ```
    /// use serde_rton::Rtid;
    /// assert_eq!(Rtid::from_pvz2_str("RTID(:34.12)")?, Rtid::Null);
    /// assert_eq!(Rtid::from_pvz2_str("RTID(:34.12@4)")?, Rtid::Alias {
    ///     alias: ":34.12".into(), table: "4".into()
    /// });
    /// # Ok::<_, serde_rton::Error>(())
    /// ```
    pub fn from_pvz2_str(text: &str) -> Result<Self, Error> {
        let Some((reference, table)) = rtid_body(text)?.split_once('@') else {
            return Ok(Self::Null);
        };
        if reference.is_empty() || table.is_empty() {
            return Ok(Self::Null);
        }
        if !reference.as_bytes()[0].is_ascii_digit() {
            return Ok(Self::Alias {
                alias: reference.into(),
                table: table.into(),
            });
        }
        let Some((generation, rest)) = reference.split_once('.') else {
            return Ok(Self::Null);
        };
        let Some((slot, stamp)) = rest.split_once('.') else {
            return Ok(Self::Null);
        };
        let id = Self::uid_from_text_parts(
            parse_decimal_prefix(generation)?,
            parse_decimal_prefix(slot)?,
            stamp,
            table,
        )?;
        Ok(if id.is_zero_uid_without_table_name() {
            Self::Null
        } else {
            id
        })
    }

    fn uid_from_text_parts(
        generation: u64,
        slot: u64,
        stamp: &str,
        table: &str,
    ) -> Result<Self, Error> {
        Ok(Self::Uid {
            generation,
            slot,
            stamp: u32::from_str_radix(stamp, 16)?,
            table_name: (table != ".").then(|| table.to_owned()),
        })
    }

    // An explicit "." in binary still carries a table field. Only subtag
    // 01 with three zero components is converted to the null payload.
    pub(crate) fn is_zero_uid_without_table_name(&self) -> bool {
        matches!(
            self,
            Self::Uid {
                generation: 0,
                slot: 0,
                stamp: 0,
                table_name: None
            }
        )
    }

    pub(crate) fn payload_tag(&self) -> RtidPayloadTag {
        match self {
            Self::Null => RtidPayloadTag::Null,
            Self::Uid {
                table_name: None, ..
            } => RtidPayloadTag::UidWithoutTableName,
            Self::Uid {
                table_name: Some(_),
                ..
            } => RtidPayloadTag::UidWithTableName,
            Self::Alias { .. } => RtidPayloadTag::Alias,
        }
    }
}

fn rtid_body(text: &str) -> Result<&str, Error> {
    text.strip_prefix("RTID(")
        .and_then(|s| s.strip_suffix(')'))
        .filter(|s| !s.contains('\n'))
        .ok_or_else(|| Error::InvalidRtid("Expected RTID(...)".into()))
}

// The client consumes a leading decimal run and ignores the rest of each
// component. Keep positive values wide so the checked profile can report them.
fn parse_decimal_prefix(text: &str) -> Result<u64, Error> {
    let text = text.trim_ascii_start();
    let rest = text.strip_prefix(['-', '+']).unwrap_or(text);
    let digits = &rest[..rest.bytes().take_while(u8::is_ascii_digit).count()];
    if digits.is_empty() {
        return Ok(0);
    }
    if text.starts_with('-') {
        return Ok(u64::from(digits.parse::<u32>()?.wrapping_neg()));
    }
    Ok(digits.parse()?)
}

fn is_ascii_decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn split_decimal_pair(pair: &str) -> Option<(&str, &str)> {
    let (first, second) = pair.split_once('.')?;
    (is_ascii_decimal(first) && is_ascii_decimal(second)).then_some((first, second))
}

impl fmt::Display for Rtid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("RTID(0)"),
            Self::Uid {
                generation,
                slot,
                stamp,
                table_name,
            } => {
                let table = table_name.as_deref().unwrap_or(".");
                write!(f, "RTID({generation}.{slot}.{stamp:08x}@{table})")
            }
            Self::Alias { alias, table } => write!(f, "RTID({alias}@{table})"),
        }
    }
}

impl FromStr for Rtid {
    type Err = Error;

    /// Parse an editable file reference. A short token without `@` imports
    /// as null. With `@`, its left half is an alias. Neither denotes a UID.
    fn from_str(text: &str) -> Result<Self, Error> {
        let body = rtid_body(text)?;
        if body == "0" {
            return Ok(Self::Null);
        }
        if body.starts_with(':') && !body.contains('@') {
            text.parse::<RuntimeHandle>()?;
            return Ok(Self::Null);
        }
        let (reference, table) = body
            .split_once('@')
            .ok_or_else(|| Error::InvalidRtid("Missing @table".into()))?;
        if reference.is_empty() || table.contains('@') {
            return Err(Error::InvalidRtid("Expected alias@table".into()));
        }
        if let Some((pair, stamp)) = reference.rsplit_once('.')
            && let Some((generation, slot)) = split_decimal_pair(pair)
            && !stamp.is_empty()
            && stamp.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Self::uid_from_text_parts(generation.parse()?, slot.parse()?, stamp, table);
        }
        Ok(Self::Alias {
            alias: reference.to_owned(),
            table: table.to_owned(),
        })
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
            Rtid::Null => {
                serializer.serialize_unit_variant("RTID", RtonTag::RtidNull as u32, "Null")
            }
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
        let tag = self.0.payload_tag();
        let field_count = match tag {
            RtidPayloadTag::Null => 1,
            RtidPayloadTag::UidWithoutTableName => 4,
            RtidPayloadTag::UidWithTableName => 5,
            RtidPayloadTag::Alias => 3,
        };
        let mut fields = serializer.serialize_tuple(field_count)?;
        fields.serialize_element(&RtidSubtag(tag))?;
        match self.0 {
            Rtid::Null => {}
            Rtid::Uid {
                generation,
                slot,
                stamp,
                table_name,
            } => {
                if let Some(table) = table_name {
                    fields.serialize_element(table)?;
                }
                fields.serialize_element(slot)?;
                fields.serialize_element(generation)?;
                fields.serialize_element(stamp)?;
            }
            Rtid::Alias { alias, table } => {
                fields.serialize_element(table)?;
                fields.serialize_element(alias)?;
            }
        }
        fields.end()
    }
}

/// Emit a bare payload tag in the Serde tuple without an integer value tag.
struct RtidSubtag(RtidPayloadTag);
impl Serialize for RtidSubtag {
    fn serialize<S: ser::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_unit_variant("RtidSubtag", self.0 as u32, "")
    }
}
