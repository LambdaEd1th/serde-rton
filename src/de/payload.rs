//! Private typed Serde payloads. RTID kinds 0..=3 and block tags 0x87/0xbb
//! are disjoint, so neither names nor descriptions need a text round trip.
use crate::binary::BinaryMetadata;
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
        let index = self.index;
        self.index += 1;
        let result: Result<_> = match (index, &mut self.field.metadata) {
            (0, metadata) => {
                let tag = match metadata {
                    BinaryMetadata::Described { .. } => RtonTag::BinaryBlob,
                    BinaryMetadata::OpaqueIndexed { .. } => RtonTag::IndexedBinaryBlob,
                };
                seed.deserialize((tag as u8).into_deserializer())
            }
            (
                1,
                BinaryMetadata::Described {
                    standard_marker: code,
                    ..
                }
                | BinaryMetadata::OpaqueIndexed { tag: code },
            ) => seed.deserialize((*code).into_deserializer()),
            (2, BinaryMetadata::Described { description, .. }) => {
                seed.deserialize(std::mem::take(description).into_deserializer())
            }
            (2, BinaryMetadata::OpaqueIndexed { .. }) | (3, BinaryMetadata::Described { .. }) => {
                seed.deserialize(std::mem::take(&mut self.field.data.0).into_deserializer())
            }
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
                let code = field(&mut seq)?;
                let block = if byte == RtonTag::BinaryBlob as u8 {
                    BinaryField::new(code, field(&mut seq)?, BinaryBlob(field(&mut seq)?))
                } else {
                    BinaryField::opaque_indexed(code, BinaryBlob(field(&mut seq)?))
                }
                .map_err(de::Error::custom)?;
                return Ok(Value::BinaryField(Box::new(block)));
            }
            let kind = Kind::try_from(byte).map_err(|_| de::Error::custom("invalid RTID kind"))?;
            Ok(Value::Rtid(match kind {
                Kind::Null => Rtid::Null,
                Kind::Alias => Rtid::Alias {
                    table: field(&mut seq)?,
                    alias: field(&mut seq)?,
                },
                Kind::UidWithoutTableName | Kind::UidWithTableName => Rtid::Uid {
                    table_name: if kind == Kind::UidWithTableName {
                        Some(field(&mut seq)?)
                    } else {
                        None
                    },
                    slot: field(&mut seq)?,
                    generation: field(&mut seq)?,
                    stamp: field(&mut seq)?,
                },
            }))
        }
    }
    fields.deserialize_seq(Payload)
}
