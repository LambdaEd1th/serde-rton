use std::io::{Read, Seek};

use byteorder::{LittleEndian, ReadBytesExt};
use integer_encoding::VarIntReader;
use serde::de::{DeserializeSeed, SeqAccess, Visitor};

use super::Deserializer;
use crate::{Error, Result, RtonTag};

struct Array<'a, 'de, R> {
    de: &'a mut Deserializer<'de, R>,
    capacity: usize,
    consumed: usize,
    offsets: Option<Vec<u32>>,
    finished: bool,
}

impl<'de, R: Read + Seek> Deserializer<'de, R> {
    pub(super) fn read_array<V: Visitor<'de>>(
        &mut self,
        compact: bool,
        visitor: V,
    ) -> Result<V::Value> {
        if self.reader.read_u8()? != RtonTag::ArrayCapacity as u8 {
            return Err(Error::ArrayCapacityTagMismatch);
        }
        let (capacity, offsets) = if compact {
            let capacity = self.reader.read_u32::<LittleEndian>()?;
            let count = capacity
                .checked_add(1)
                .ok_or_else(|| Error::Message("Compact array capacity overflow".into()))?;
            // Read the table incrementally so a truncated frame only allocates
            // space for the entries actually present.
            let mut offsets = Vec::with_capacity(count.min(1024) as usize);
            for _ in 0..count {
                offsets.push(self.reader.read_u32::<LittleEndian>()?);
            }
            (capacity as usize, Some(offsets))
        } else {
            let capacity = usize::try_from(self.reader.read_varint::<u64>()?)
                .map_err(|_| Error::ArrayOverflow)?;
            (capacity, None)
        };
        if let Some(layout) = &mut self.layout {
            layout.capacities.push(capacity);
        }
        let mut array = Array {
            de: self,
            capacity,
            consumed: 0,
            offsets,
            finished: false,
        };
        let value = visitor.visit_seq(&mut array)?;
        // Fixed-size Serde visitors need not ask for an extra element.
        if !array.at_end()? {
            return Err(Error::ArrayEndMismatch);
        }
        Ok(value)
    }
}

impl<R: Read + Seek> Array<'_, '_, R> {
    fn validate_offset(&mut self) -> Result<()> {
        if let Some(offsets) = &self.offsets {
            let expected = offsets[self.consumed];
            if expected != 0 {
                let actual = self.de.frame_position()?;
                if expected != actual {
                    return Err(Error::Message(format!(
                        "Compact array offset mismatch: expected {expected}, got {actual}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn at_end(&mut self) -> Result<bool> {
        if self.finished {
            return Ok(true);
        }
        if self.de.peek_tag()? == RtonTag::ArrayEnd as u8 {
            if self.consumed != self.capacity {
                self.de.record_issue(|offset| crate::china::Issue::Array {
                    offset,
                    declared: self.capacity,
                    actual: self.consumed,
                })?;
            }
            // A full legacy inner array can end immediately before its
            // parent's FE. Its final offset already points here.
            let belongs_to_parent = match &self.offsets {
                Some(offsets) if self.consumed == self.capacity => {
                    offsets[self.consumed] == self.de.frame_position()?
                }
                _ => false,
            };
            if !belongs_to_parent {
                self.de.take_tag()?;
            }
        } else if self.consumed < self.capacity {
            return Ok(false);
        } else if self.offsets.is_none() {
            return Err(Error::ArrayCapacityExceeded);
        }
        // Older writers omitted FE on full compact arrays. Accept them only
        // at capacity and keep validating their end offset.
        self.validate_offset()?;
        if let Some(offsets) = &self.offsets
            && offsets[self.consumed + 1..].iter().any(|&slot| slot != 0)
        {
            return Err(Error::Message("Nonzero unused compact array offset".into()));
        }
        self.finished = true;
        Ok(true)
    }
}

impl<'de, R: Read + Seek> SeqAccess<'de> for Array<'_, 'de, R> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.at_end()? {
            return Ok(None);
        }
        self.validate_offset()?;
        self.consumed += 1;
        seed.deserialize(&mut *self.de).map(Some)
    }
}
