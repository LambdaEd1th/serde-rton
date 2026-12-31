//! RTON file markers and tag identifiers.
//!
//! These constants and tags describe Standard RTON and Indexed RTON.

use num_enum::TryFromPrimitive;

// ================= CONSTANTS =================

/// File magic shared by both RTON encodings.
pub const FILE_HEADER: &[u8] = b"RTON";
/// Footer shared by both RTON encodings.
pub const FILE_FOOTER: &[u8] = b"DONE";
/// Standard RTON header fields `(1, 0)` as a little-endian word.
pub const STANDARD_FILE_VERSION: u32 = 1;
/// Indexed RTON header fields `(1, 1)` as a little-endian word.
pub const INDEXED_FILE_VERSION: u32 = 0x0001_0001;

/// Raw RTON tag byte identifiers.
///
/// Standard RTON uses tags such as `0x85` for objects and `0x90`-`0x93` for
/// interned strings. Indexed RTON additionally uses `0xB0`-`0xBC`
/// tags for offset-addressed strings, indexed arrays, RTID, binary blobs, and
/// booleans.
#[derive(Debug, Eq, PartialEq, TryFromPrimitive, Clone, Copy)]
#[repr(u8)]
pub enum RtonTag {
    /// Boolean false.
    BooleanFalse = 0x00,
    /// Boolean true.
    BooleanTrue = 0x01,
    /// Literal `*` key or value in Standard RTON. Does not occupy a string table slot.
    StringAsterisk = 0x02,

    I8 = 0x08,
    I8Zero = 0x09,
    U8 = 0x0a,
    U8Zero = 0x0b,

    I16 = 0x10,
    I16Zero = 0x11,
    U16 = 0x12,
    U16Zero = 0x13,

    I32 = 0x20,
    I32Zero = 0x21,
    U32 = 0x26,
    U32Zero = 0x27,

    I64 = 0x40,
    I64Zero = 0x41,
    U64 = 0x46,
    U64Zero = 0x47,

    /// Raw bits from the signed i32 writer. No ZigZag transformation.
    I32RawVarInt = 0x24,
    I32ZigZagVarInt = 0x25,
    /// Unsigned varint (adaptive in PvZ2's dedicated unsigned writer).
    U32VarInt = 0x28,

    /// Raw bits from the signed i64 writer. No ZigZag transformation.
    I64RawVarInt = 0x44,
    I64ZigZagVarInt = 0x45,
    /// Unsigned varint (adaptive in PvZ2's dedicated unsigned writer).
    U64VarInt = 0x48,

    F32 = 0x22,
    F32Zero = 0x23,
    F64 = 0x42,
    F64Zero = 0x43,

    /// Direct Latin-1 / single-byte string.
    StringLatin1Direct = 0x81,
    /// Direct wide string. Writers emit UTF-8. The China converter also accepts paired surrogate units.
    StringWideDirect = 0x82,
    /// Interned Latin-1 / single-byte string definition.
    StringLatin1Definition = 0x90,
    /// Reference to a previous [`RtonTag::StringLatin1Definition`].
    StringLatin1Reference = 0x91,
    /// Interned wide string definition, using the same units as `StringWideDirect`.
    StringWideDefinition = 0x92,
    /// Reference to a previous [`RtonTag::StringWideDefinition`].
    StringWideReference = 0x93,

    BinaryBlob = 0x87,

    Rtid = 0x83,
    RtidNull = 0x84,

    ObjectBegin = 0x85,
    ArrayBegin = 0x86,

    /// Array capacity marker.
    ///
    /// Generic readers allow spare slots. The China converter requires an exact count.
    ArrayCapacity = 0xfd,

    /// Array end marker for both encodings.
    ArrayEnd = 0xfe,

    /// Object end marker.
    ObjectEnd = 0xff,

    // ---- Indexed RTON tags (0xB0–0xBC) -----------------------------------
    //
    // The client adds offsets when loading Standard RTON for runtime access.
    /// Indexed Latin-1 / single-byte string definition.
    ///
    /// Payload: `u32 byte_len_including_nul`, then Latin-1 bytes including the
    /// trailing NUL.  References point at the absolute output offset of this
    /// byte payload.
    IndexedLatin1StringDefinition = 0xB0,

    /// Indexed Latin-1 / single-byte string reference.
    ///
    /// Payload: `u32 payload_offset`.
    IndexedLatin1StringReference = 0xB1,

    /// Indexed UTF-32 string definition.
    ///
    /// A `u32` byte length precedes the UTF-32LE code points and trailing zero.
    IndexedUtf32StringDefinition = 0xB2,

    /// Indexed UTF-32 string reference.
    ///
    /// Payload: `u32 payload_offset`.
    IndexedUtf32StringReference = 0xB3,

    /// Indexed Latin-1 / single-byte string definition with value-end offset tracking.
    ///
    /// B0 plus the absolute `u32` offset immediately after the associated value.
    IndexedLatin1StringDefinitionWithValueEndOffset = 0xB4,

    /// Indexed Latin-1 / single-byte string reference with value-end offset tracking.
    ///
    /// B1 plus the absolute `u32` offset immediately after the associated value.
    IndexedLatin1StringReferenceWithValueEndOffset = 0xB5,

    /// Indexed UTF-32 string definition with value-end offset tracking.
    ///
    /// B2 plus the absolute `u32` offset immediately after the associated value.
    IndexedUtf32StringDefinitionWithValueEndOffset = 0xB6,

    /// Indexed UTF-32 string reference with value-end offset tracking.
    ///
    /// B3 plus the absolute `u32` offset immediately after the associated value.
    IndexedUtf32StringReferenceWithValueEndOffset = 0xB7,

    /// Indexed object start, including the explicit root at byte 8.
    IndexedObjectBegin = 0xB8,

    /// Indexed array start.
    ///
    /// A `0xFD` marker and `u32` capacity precede `capacity + 1` offsets.
    /// The last used slot points past `0xFE`. Unused slots are zero.
    IndexedArrayBegin = 0xB9,

    /// Indexed RtDb object reference, including the null subtag.
    IndexedRtid = 0xBA,

    /// Indexed binary blob.
    ///
    /// A description or opaque tag precedes the `u32` length and raw bytes.
    IndexedBinaryBlob = 0xBB,

    /// Bool with a payload byte (0 → false, non-zero → true).
    IndexedBoolean = 0xBC,
}

/// RTID payload sub-tag byte identifiers.
#[derive(Debug, Eq, PartialEq, TryFromPrimitive, Clone, Copy)]
#[repr(u8)]
pub enum RtidPayloadTag {
    /// RTID zero / null.
    Null = 0x00,
    /// Numeric UID with no table name field.
    UidWithoutTableName = 0x01,
    /// Numeric UID with a UTF-8 table name field.
    UidWithTableName = 0x02,
    /// `alias@table` in text, table then alias on the wire.
    Alias = 0x03,
}
