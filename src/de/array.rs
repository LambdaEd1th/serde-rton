use std::io::{Read, Seek};

use byteorder::{LittleEndian, ReadBytesExt};
use integer_encoding::VarIntReader;
use serde::de::{DeserializeSeed, SeqAccess, Visitor};

use super::Deserializer;
use crate::{Error, Result, RtonTag, frame::array_table_end};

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
        indexed: bool,
        visitor: V,
    ) -> Result<V::Value> {
        if self.reader.read_u8()? != RtonTag::ArrayCapacity as u8 {
            return Err(Error::ArrayCapacityTagMismatch);
        }
        let (capacity, offsets) = if indexed {
            let capacity = self.reader.read_u32::<LittleEndian>()?;
            array_table_end(self.frame_position()?, capacity)?;
            let count = capacity as usize + 1;
            // Grow incrementally so a short frame cannot trigger a full-table allocation.
            let mut offsets = Vec::new();
            while offsets.len() < count {
                let batch = (count - offsets.len()).min(1024);
                offsets
                    .try_reserve(batch)
                    .map_err(Error::ArrayAllocationFailed)?;
                for _ in 0..batch {
                    offsets.push(self.reader.read_u32::<LittleEndian>()?);
                }
            }
            (capacity as usize, Some(offsets))
        } else {
            let capacity = usize::try_from(self.reader.read_varint::<u64>()?)
                .map_err(|_| Error::ArrayCapacityOutOfRange)?;
            (capacity, None)
        };
        if let Some(layout) = &mut self.layout {
            layout.array_capacities.push(capacity);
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
        if !array.finish_if_at_end()? {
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
                        "Indexed array offset mismatch: expected {expected}, got {actual}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn finish_if_at_end(&mut self) -> Result<bool> {
        if self.finished {
            return Ok(true);
        }
        if self.de.peek_tag()? != RtonTag::ArrayEnd as u8 {
            if self.consumed < self.capacity {
                return Ok(false);
            }
            return Err(if self.offsets.is_some() {
                Error::ArrayEndMismatch
            } else {
                Error::ArrayCapacityExceeded
            });
        }
        if self.consumed != self.capacity {
            self.de.record_first_layout_issue(|offset| {
                crate::china::Issue::ArrayCountMismatch {
                    offset,
                    declared: self.capacity,
                    actual: self.consumed,
                }
            })?;
        }
        // Both encodings terminate even a full or empty array. The final used
        // Indexed offset points just past this array's own terminator.
        self.de.take_tag()?;
        self.validate_offset()?;
        if let Some(offsets) = &self.offsets
            && offsets[self.consumed + 1..].iter().any(|&slot| slot != 0)
        {
            return Err(Error::Message("Nonzero unused indexed array offset".into()));
        }
        self.finished = true;
        Ok(true)
    }
}

impl<'de, R: Read + Seek> SeqAccess<'de> for Array<'_, 'de, R> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.finish_if_at_end()? {
            return Ok(None);
        }
        self.validate_offset()?;
        self.consumed += 1;
        seed.deserialize(&mut *self.de).map(Some)
    }
}
