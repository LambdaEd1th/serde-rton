//! Serialize map keys through the normal string tables without letting
//! Serde emit a numeric, RTID or container tag in key position.

use std::io::Write;

use serde::{
    Serialize,
    ser::{self, Impossible},
};

use super::Serializer;
use crate::{Error, Result};

pub(super) struct Key<'a, W>(pub &'a mut Serializer<W>);

fn invalid<T>() -> Result<T> {
    Err(Error::Message("RTON object keys must be strings".into()))
}

macro_rules! reject {
    ($($method:ident($($arg:ty),*) $(=> $output:ty)?;)+) => {
        $(fn $method(self, $(_: $arg),*) -> Result<reject!(@result $($output)?)> {
            invalid()
        })+
    };
    (@result) => { () };
    (@result $output:ty) => { $output };
}

impl<W: Write> ser::Serializer for Key<'_, W> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Impossible<(), Error>;
    type SerializeTuple = Impossible<(), Error>;
    type SerializeTupleStruct = Impossible<(), Error>;
    type SerializeTupleVariant = Impossible<(), Error>;
    type SerializeMap = Impossible<(), Error>;
    type SerializeStruct = Impossible<(), Error>;
    type SerializeStructVariant = Impossible<(), Error>;

    fn is_human_readable(&self) -> bool {
        false
    }

    fn serialize_str(self, value: &str) -> Result<()> {
        self.0.serialize_str(value)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<()> {
        if name != "DirectStr" {
            return value.serialize(self);
        }
        let previous = std::mem::replace(&mut self.0.pending_direct_str, true);
        let result = value.serialize(Key(self.0));
        self.0.pending_direct_str = previous;
        result
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<()> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<()> {
        invalid()
    }

    reject! {
        serialize_bool(bool);
        serialize_i8(i8);
        serialize_i16(i16);
        serialize_i32(i32);
        serialize_i64(i64);
        serialize_u8(u8);
        serialize_u16(u16);
        serialize_u32(u32);
        serialize_u64(u64);
        serialize_f32(f32);
        serialize_f64(f64);
        serialize_char(char);
        serialize_bytes(&[u8]);
        serialize_none();
        serialize_unit();
        serialize_unit_struct(&'static str);
        serialize_unit_variant(&'static str, u32, &'static str);
        serialize_seq(Option<usize>) => Self::SerializeSeq;
        serialize_tuple(usize) => Self::SerializeTuple;
        serialize_tuple_struct(&'static str, usize) => Self::SerializeTupleStruct;
        serialize_tuple_variant(&'static str, u32, &'static str, usize) => Self::SerializeTupleVariant;
        serialize_map(Option<usize>) => Self::SerializeMap;
        serialize_struct(&'static str, usize) => Self::SerializeStruct;
        serialize_struct_variant(&'static str, u32, &'static str, usize) => Self::SerializeStructVariant;
    }
}
