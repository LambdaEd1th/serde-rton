//! Binary blocks have an independent Latin-1 description and raw payload.

use crate::{Error, RtonTag};
use regex::Regex;
use serde::{Serialize, Serializer};
use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

const HEX: &[u8] = b"0123456789ABCDEF";

fn digits(b: u8) -> [u8; 2] {
    [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]]
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let [a, b] = digits(b);
        text.push(char::from(a));
        text.push(char::from(b));
    }
    text
}

pub(crate) const FIELD: &str = "$serde_rton::BinaryField";

/// Raw bytes with the conventional uppercase hex description and zero marker.
/// `Display` renders the PvZ-style `$BINARY("0A0B", 2)`.
#[derive(Debug, Clone, PartialEq)]
pub struct BinaryBlob(pub Vec<u8>);

impl Serialize for BinaryBlob {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

/// A block that cannot be reconstructed from its bytes alone.
///
/// Its editable extension `$BINARY("0102", 2, 0, "696D67")` stores the raw
/// bytes and Latin-1 description (here `img`) as hex. Length and Standard
/// marker are decimal. For an opaque Indexed block the third argument is
/// the description tag and the fourth is `null`.
#[derive(Debug, Clone, PartialEq)]
pub struct BinaryField {
    pub(crate) metadata: BinaryMetadata,
    /// Actual bytes, independent of the description.
    pub data: BinaryBlob,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BinaryMetadata {
    Described {
        standard_marker: u8,
        description: String,
    },
    OpaqueIndexed {
        tag: u8,
    },
}

impl BinaryField {
    /// Build a standard block. Indexed can encode its description and bytes
    /// but has no place for a nonzero standard marker.
    pub fn new(standard_marker: u8, description: String, data: BinaryBlob) -> Result<Self, Error> {
        if description.chars().any(|c| c as u32 > 255) {
            return Err(Error::InvalidBinaryBlob(
                "Description must be Latin-1".into(),
            ));
        }
        Ok(Self {
            metadata: BinaryMetadata::Described {
                standard_marker,
                description,
            },
            data,
        })
    }

    /// Preserve an unknown Indexed description tag and its raw data.
    pub fn opaque_indexed(tag: u8, data: BinaryBlob) -> Result<Self, Error> {
        if matches!(
            RtonTag::try_from(tag),
            Ok(RtonTag::IndexedLatin1StringDefinition | RtonTag::IndexedLatin1StringReference)
        ) {
            return Err(Error::InvalidBinaryBlob(
                "Indexed description required".into(),
            ));
        }
        Ok(Self {
            metadata: BinaryMetadata::OpaqueIndexed { tag },
            data,
        })
    }

    /// Marker for Standard output. Described Indexed blocks default to zero.
    pub fn standard_marker(&self) -> Option<u8> {
        match self.metadata {
            BinaryMetadata::Described {
                standard_marker, ..
            } => Some(standard_marker),
            BinaryMetadata::OpaqueIndexed { .. } => None,
        }
    }

    /// Unknown Indexed subtag, present only for opaque blocks.
    pub fn opaque_indexed_tag(&self) -> Option<u8> {
        match self.metadata {
            BinaryMetadata::OpaqueIndexed { tag } => Some(tag),
            BinaryMetadata::Described { .. } => None,
        }
    }

    /// Latin-1 description, including empty strings. Opaque blocks have none.
    pub fn description(&self) -> Option<&str> {
        match &self.metadata {
            BinaryMetadata::Described { description, .. } => Some(description),
            BinaryMetadata::OpaqueIndexed { .. } => None,
        }
    }

    /// Whether a bare [`BinaryBlob`] reproduces the marker and description.
    pub(crate) fn has_default_metadata(&self) -> bool {
        let BinaryMetadata::Described {
            standard_marker: 0,
            description: text,
        } = &self.metadata
        else {
            return false;
        };
        self.data.0.len().checked_mul(2) == Some(text.len())
            && self
                .data
                .0
                .iter()
                .zip(text.as_bytes().as_chunks::<2>().0)
                .all(|(&b, &pair)| pair == digits(b))
    }
}

impl Serialize for BinaryField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return serializer.collect_str(self);
        }
        let BinaryMetadata::Described {
            standard_marker,
            description,
        } = &self.metadata
        else {
            return Err(serde::ser::Error::custom(
                "Unknown Indexed binary tag cannot be written as Standard RTON",
            ));
        };
        serializer.serialize_newtype_struct(FIELD, &(standard_marker, description, &self.data))
    }
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, Error> {
    // Called only with ASCII captures from the patterns below.
    if !hex.len().is_multiple_of(2) {
        return Err(Error::InvalidBinaryBlob("Odd number of hex digits".into()));
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| Ok(u8::from_str_radix(&hex[i..i + 2], 16)?))
        .collect()
}

fn parse_payload(caps: &regex::Captures<'_>) -> Result<BinaryBlob, Error> {
    let len: u64 = caps[2].parse()?;
    if caps[1].len() as u64 / 2 != len {
        return Err(Error::InvalidBinaryBlob(format!(
            "Length mismatch: declared {len}, found {} bytes",
            caps[1].len() / 2
        )));
    }
    Ok(BinaryBlob(decode_hex(&caps[1])?))
}

impl FromStr for BinaryBlob {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        static PATTERN: OnceLock<Result<Regex, regex::Error>> = OnceLock::new();
        let caps = PATTERN
            .get_or_init(|| Regex::new(r#"^\$BINARY\("([0-9a-fA-F]*)",\s*([0-9]+)\)$"#))
            .as_ref()
            .map_err(|e| Error::Regex(e.clone()))?
            .captures(s)
            .ok_or_else(|| Error::InvalidBinaryBlob("Expected $BINARY(\"hex\", len)".into()))?;
        parse_payload(&caps)
    }
}

impl FromStr for BinaryField {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        static PATTERN: OnceLock<Result<Regex, regex::Error>> = OnceLock::new();
        let caps = PATTERN
            .get_or_init(|| Regex::new(r#"^\$BINARY\("([0-9a-fA-F]*)",\s*([0-9]+),\s*([0-9]+),\s*(?:"([0-9a-fA-F]*)"|null)\)$"#))
            .as_ref().map_err(|e| Error::Regex(e.clone()))?
            .captures(s).ok_or_else(|| Error::InvalidBinaryBlob("Expected extended $BINARY field".into()))?;
        let code = caps[3].parse()?;
        let data = parse_payload(&caps)?;
        if let Some(text) = caps.get(4) {
            let description = decode_hex(text.as_str())?
                .into_iter()
                .map(char::from)
                .collect();
            Self::new(code, description, data)
        } else {
            Self::opaque_indexed(code, data)
        }
    }
}

impl BinaryBlob {
    fn write_prefix(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "$BINARY(\"")?;
        for b in &self.0 {
            write!(f, "{b:02X}")?;
        }
        write!(f, "\", {}", self.0.len())
    }
}

impl fmt::Display for BinaryBlob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_prefix(f)?;
        write!(f, ")")
    }
}

impl fmt::Display for BinaryField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.data.write_prefix(f)?;
        match &self.metadata {
            BinaryMetadata::Described {
                standard_marker,
                description,
            } => {
                write!(f, ", {standard_marker}, \"")?;
                for c in description.chars() {
                    write!(f, "{:02X}", u8::try_from(c).map_err(|_| fmt::Error)?)?;
                }
                write!(f, "\")")
            }
            BinaryMetadata::OpaqueIndexed { tag } => write!(f, ", {tag}, null)"),
        }
    }
}
