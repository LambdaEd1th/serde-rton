//! Shared interpretation of the version word and optional root marker.

use crate::{
    Error, Result, RtonTag,
    tags::{COMPACT_FILE_VERSION, FILE_HEADER, STANDARD_FILE_VERSION},
};

/// Binary encoding declared by the eight-byte RTON header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileVersion {
    Standard,
    Compact,
}

impl FileVersion {
    /// Inspect only the magic and version word. Use [`Self::root_offset`] for the next byte.
    pub fn from_header(bytes: &[u8]) -> Result<Self> {
        let version = bytes
            .strip_prefix(FILE_HEADER)
            .and_then(|tail| tail.get(..4))
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or(Error::InvalidHeader)?;
        match version {
            STANDARD_FILE_VERSION => Ok(Self::Standard),
            COMPACT_FILE_VERSION => Ok(Self::Compact),
            _ => Err(Error::Message(format!("Unsupported version: {version}"))),
        }
    }

    /// Offset of the first key (or object end), relative to the frame start.
    /// Tolerate explicit roots on standard files without changing their version.
    pub fn root_offset(self, first: u8) -> Result<usize> {
        match (self, RtonTag::try_from(first).ok()) {
            (_, Some(RtonTag::CompactObjectBegin))
            | (Self::Standard, Some(RtonTag::ObjectBegin)) => Ok(9),
            (Self::Standard, _) => Ok(8),
            (Self::Compact, _) => Err(Error::Message(
                "Compact RTON version requires compact object root".into(),
            )),
        }
    }
}
