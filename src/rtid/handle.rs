use super::{is_ascii_decimal, rtid_body, split_decimal_pair};
use crate::Error;
use std::{fmt, str::FromStr};

/// A live RtDb handle, written as `RTID(:slot.generation@table_id)`.
///
/// The table number is omitted when it matches the current table.
/// This type has no RTON payload. Converting a handle to a persistent
/// [`super::Rtid`] requires looking up the record in the live table.
///
/// ```
/// use serde_rton::RuntimeHandle;
/// let live: RuntimeHandle = "RTID(:34.12@4)".parse()?;
/// assert_eq!(live.relative_to(4).to_string(), "RTID(:34.12)");
/// # Ok::<_, serde_rton::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeHandle {
    slot: u32,
    generation: u32,
    table_id: Option<u16>,
}

impl RuntimeHandle {
    /// Check the client's 16+32 and 24+24 bit slot/generation layouts
    /// and the 14-bit table identifier. Zero is a valid explicit table.
    pub fn new(slot: u32, generation: u32, table_id: Option<u16>) -> Result<Self, Error> {
        if slot > 0xff_ffff || (slot > 0xffff && generation > 0xff_ffff) {
            return Err(Error::InvalidRtid(
                "Slot or generation exceeds the runtime handle width".into(),
            ));
        }
        if table_id.is_some_and(|id| id > 0x3fff) {
            return Err(Error::InvalidRtid(
                "Runtime table ID exceeds 14 bits".into(),
            ));
        }
        Ok(Self {
            slot,
            generation,
            table_id,
        })
    }

    pub fn slot(self) -> u32 {
        self.slot
    }

    pub fn generation(self) -> u32 {
        self.generation
    }

    /// `None` means the current table must be supplied by the caller.
    pub fn table_id(self) -> Option<u16> {
        self.table_id
    }

    /// Omit the qualifier when the handle refers to the current table.
    pub fn relative_to(mut self, current_table: u16) -> Self {
        self.table_id = self.table_id.filter(|&id| id != current_table);
        self
    }
}

impl FromStr for RuntimeHandle {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let invalid = || {
            Error::InvalidRtid(
                "Expected RTID(:slot.generation) or RTID(:slot.generation@table_id)".into(),
            )
        };
        let body = rtid_body(text)?.strip_prefix(':').ok_or_else(invalid)?;
        let (pair, table_id) = match body.split_once('@') {
            Some((pair, id)) if is_ascii_decimal(id) => (pair, Some(id.parse()?)),
            Some(_) => return Err(invalid()),
            None => (body, None),
        };
        let (slot, generation) = split_decimal_pair(pair).ok_or_else(invalid)?;
        Self::new(slot.parse()?, generation.parse()?, table_id)
    }
}

impl fmt::Display for RuntimeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RTID(:{}.{}", self.slot, self.generation)?;
        if let Some(table_id) = self.table_id {
            write!(f, "@{table_id}")?;
        }
        f.write_str(")")
    }
}
