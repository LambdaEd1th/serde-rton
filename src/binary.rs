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
/// bytes, length, standard marker and Latin-1 description (here `img`) in hex.
/// The last argument is `null` for an unrecognized Indexed description tag.
#[derive(Debug, Clone, PartialEq)]
pub struct BinaryField {
    /// Standard marker, or the original Indexed tag when `description` is absent.
    pub(crate) marker: u8,
    /// Text stored separately from the payload. An empty description is valid.
    pub(crate) description: Option<String>,
    /// Actual bytes, independent of the description.
    pub data: BinaryBlob,
}

impl BinaryField {
    /// Build a standard block. Indexed can encode its description and bytes
    /// but has no place for a nonzero standard marker.
    pub fn new(marker: u8, description: String, data: BinaryBlob) -> Result<Self, Error> {
        if description.chars().any(|c| c as u32 > 255) {
            return Err(Error::InvalidBinaryBlob(
                "Description must be Latin-1".into(),
            ));
        }
        Ok(Self {
            marker,
            description: Some(description),
            data,
        })
    }

    /// Standard marker, or the Indexed subtag for an opaque block.
    pub fn marker(&self) -> u8 {
        self.marker
    }

    /// Original Latin-1 description. Unknown Indexed subtags have none.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub(crate) fn is_canonical(&self) -> bool {
        let Some(text) = &self.description else {
            return false;
        };
        self.marker == 0
            && self.data.0.len().checked_mul(2) == Some(text.len())
            && self
                .data
                .0
                .iter()
                .zip(text.as_bytes().as_chunks::<2>().0)
                .all(|(&b, &pair)| pair == digits(b))
    }

    pub(crate) fn check_opaque_tag(marker: u8) -> Result<(), Error> {
        if marker == RtonTag::IndexedLatin1StringDefinition as u8
            || marker == RtonTag::IndexedLatin1StringReference as u8
        {
            return Err(Error::InvalidBinaryBlob(
                "Indexed description required".into(),
            ));
        }
        Ok(())
    }
}

impl Serialize for BinaryField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return serializer.collect_str(self);
        }
        let description = self.description.as_ref().ok_or_else(|| {
            serde::ser::Error::custom(
                "Unknown Indexed binary tag cannot be written as standard RTON",
            )
        })?;
        serializer.serialize_newtype_struct(FIELD, &(self.marker, description, &self.data))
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
        let marker = caps[3].parse()?;
        let description = if let Some(text) = caps.get(4) {
            Some(
                decode_hex(text.as_str())?
                    .into_iter()
                    .map(char::from)
                    .collect(),
            )
        } else {
            Self::check_opaque_tag(marker)?;
            None
        };
        Ok(Self {
            marker,
            description,
            data: parse_payload(&caps)?,
        })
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
        write!(f, ", {}, ", self.marker)?;
        if let Some(description) = &self.description {
            write!(f, "\"")?;
            for c in description.chars() {
                write!(f, "{:02X}", u8::try_from(c).map_err(|_| fmt::Error)?)?;
            }
            write!(f, "\")")
        } else {
            write!(f, "null)")
        }
    }
}
