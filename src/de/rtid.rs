//! Pass the payload to typed visitors before converting it to text. A raw name
//! such as `1.2.3` cannot be distinguished from a UID after formatting.

use std::fmt;
use std::io::Read;

use byteorder::{LittleEndian, ReadBytesExt};
use integer_encoding::VarIntReader;
use serde::de::{
    self, DeserializeSeed, IntoDeserializer, SeqAccess, Visitor, value::SeqAccessDeserializer,
};

use super::read_utf8_string_payload;
use crate::{Error, Result, Rtid, RtidPayloadTag as Kind, RtonTag};

struct Fields<'a, R> {
    reader: &'a mut R,
    kind: Kind,
    index: u8,
}

impl<'de, R: Read> SeqAccess<'de> for Fields<'_, R> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        let index = self.index;
        self.index += 1;
        let value: Result<T::Value> = match (self.kind, index) {
            (kind, 0) => seed.deserialize((kind as u8).into_deserializer()),
            (Kind::RawString, 1 | 2) | (Kind::UidWithName, 1) => {
                seed.deserialize(read_utf8_string_payload(self.reader)?.into_deserializer())
            }
            (Kind::UidWithoutName, 1 | 2) | (Kind::UidWithName, 2 | 3) => {
                seed.deserialize(self.reader.read_varint::<u64>()?.into_deserializer())
            }
            (Kind::UidWithoutName, 3) | (Kind::UidWithName, 4) => {
                seed.deserialize(self.reader.read_u32::<LittleEndian>()?.into_deserializer())
            }
            _ => return Ok(None),
        };
        value.map(Some)
    }
}

pub(super) fn visit<'de, V: Visitor<'de>>(
    reader: &mut impl Read,
    tag: RtonTag,
    typed: bool,
    visitor: V,
) -> Result<V::Value> {
    let kind = if tag == RtonTag::RtidNull {
        Kind::Null
    } else {
        let byte = reader.read_u8()?;
        Kind::try_from(byte).map_err(|_| Error::UnknownRtidSubId(byte))?
    };
    let fields = SeqAccessDeserializer::new(Fields {
        reader,
        kind,
        index: 0,
    });
    if typed {
        visitor.visit_newtype_struct(fields)
    } else {
        // Ordinary Serde strings and schema-less third-party visitors.
        visitor.visit_string(decode(fields)?.to_string())
    }
}

pub(crate) fn decode<'de, D: de::Deserializer<'de>>(
    fields: D,
) -> std::result::Result<Rtid, D::Error> {
    struct Payload;
    impl<'de> Visitor<'de> for Payload {
        type Value = Rtid;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an RTON resource identifier payload")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Rtid, A::Error> {
            fn field<'de, T: de::Deserialize<'de>, A: SeqAccess<'de>>(
                seq: &mut A,
            ) -> std::result::Result<T, A::Error> {
                seq.next_element()?
                    .ok_or_else(|| de::Error::custom("incomplete RTID"))
            }

            let byte: u8 = field(&mut seq)?;
            let kind = Kind::try_from(byte).map_err(|_| de::Error::custom("invalid RTID kind"))?;
            Ok(match kind {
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
            })
        }
    }
    fields.deserialize_seq(Payload)
}
