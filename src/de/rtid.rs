//! Pass the payload to typed visitors before converting it to text. A raw name
//! such as `1.2.3` cannot be distinguished from a UID after formatting.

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
    match super::payload::decode(fields)? {
        crate::Value::Rtid(id) => Ok(id),
        _ => Err(de::Error::custom("expected an RTID")),
    }
}
