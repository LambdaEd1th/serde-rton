//! Private typed Serde payloads. RTID kinds 0..=3 and block tags 0x87/0xbb
//! are disjoint, so neither names nor descriptions need a text round trip.
use std::fmt;

use crate::{BinaryBlob, BinaryField, Error, Result, Rtid, RtidPayloadTag as Kind, RtonTag, Value};
use serde::de::{
    self, DeserializeSeed, IntoDeserializer, SeqAccess, Visitor, value::SeqAccessDeserializer,
};

struct BlockFields {
    field: BinaryField,
    index: u8,
}

impl<'de> SeqAccess<'de> for BlockFields {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.index == 2 && self.field.description.is_none() {
            self.index = 3; // Opaque Indexed block.
        }
        let index = self.index;
        self.index += 1;
        let result: Result<_> = match index {
            0 => {
                let tag = if self.field.description.is_some() {
                    RtonTag::BinaryBlob
                } else {
                    RtonTag::IndexedBinaryBlob
                };
                seed.deserialize((tag as u8).into_deserializer())
            }
            1 => seed.deserialize(self.field.marker.into_deserializer()),
            2 => seed.deserialize(
                self.field
                    .description
                    .take()
                    .unwrap_or_default()
                    .into_deserializer(),
            ),
            3 => seed.deserialize(std::mem::take(&mut self.field.data.0).into_deserializer()),
            _ => return Ok(None),
        };
        result.map(Some)
    }
}

pub(super) fn visit_field<'de, V: Visitor<'de>>(
    field: BinaryField,
    visitor: V,
) -> Result<V::Value> {
    visitor.visit_newtype_struct(SeqAccessDeserializer::new(BlockFields { field, index: 0 }))
}

pub(crate) fn decode<'de, D: de::Deserializer<'de>>(
    fields: D,
) -> std::result::Result<Value, D::Error> {
    struct Payload;
    impl<'de> Visitor<'de> for Payload {
        type Value = Value;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an RTON binary or RTID payload")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Value, A::Error> {
            fn field<'de, T: de::Deserialize<'de>, A: SeqAccess<'de>>(
                seq: &mut A,
            ) -> std::result::Result<T, A::Error> {
                seq.next_element()?
                    .ok_or_else(|| de::Error::custom("incomplete RTON payload"))
            }

            let byte: u8 = field(&mut seq)?;
            if byte == RtonTag::BinaryBlob as u8 || byte == RtonTag::IndexedBinaryBlob as u8 {
                let marker = field(&mut seq)?;
                let description = if byte == RtonTag::BinaryBlob as u8 {
                    Some(field(&mut seq)?)
                } else {
                    None
                };
                return Ok(Value::BinaryField(Box::new(BinaryField {
                    marker,
                    description,
                    data: BinaryBlob(field(&mut seq)?),
                })));
            }
            let kind = Kind::try_from(byte).map_err(|_| de::Error::custom("invalid RTID kind"))?;
            Ok(Value::Rtid(match kind {
                Kind::Null => Rtid::Null,
                Kind::RawString => Rtid::Raw {
                    parent: field(&mut seq)?,
                    name: field(&mut seq)?,
                },
                Kind::UidWithoutName | Kind::UidWithName => Rtid::Uid {
                    name: if kind == Kind::UidWithName {
                        Some(field(&mut seq)?)
                    } else {
                        None
                    },
                    group: field(&mut seq)?,
                    id: field(&mut seq)?,
                    obj: field(&mut seq)?,
                },
            }))
        }
    }
    fields.deserialize_seq(Payload)
}
