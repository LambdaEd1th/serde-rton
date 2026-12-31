//! Frame version, object boundaries and source encoding information.

use crate::{
    Error, Result, RtonTag, Value,
    china::Issue,
    tags::{FILE_HEADER, INDEXED_FILE_VERSION, STANDARD_FILE_VERSION},
};

/// Binary encoding declared by the eight-byte RTON header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileVersion {
    /// Standard RTON (version 1) has an implicit root object.
    Standard,
    /// Indexed RTON (version `0x0001_0001`) stores offsets for runtime access.
    Indexed,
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
            INDEXED_FILE_VERSION => Ok(Self::Indexed),
            _ => Err(Error::Message(format!("Unsupported version: {version}"))),
        }
    }

    /// Offset of the first key or object end. A standard root is implicit.
    /// An Indexed root begins with `0xb8`.
    pub fn root_offset(self, first: u8) -> Result<usize> {
        match (self, RtonTag::try_from(first).ok()) {
            (Self::Standard, Some(RtonTag::ObjectBegin | RtonTag::IndexedObjectBegin)) => Err(
                Error::Message("Standard RTON requires an implicit root at byte 8".into()),
            ),
            (Self::Standard, _) => Ok(8),
            (Self::Indexed, Some(RtonTag::IndexedObjectBegin)) => Ok(9),
            (Self::Indexed, _) => Err(Error::Message(
                "Indexed RTON requires an indexed object root at byte 8".into(),
            )),
        }
    }

    /// Whether this byte starts a string key in an object of this encoding.
    /// Literal values, including the asterisk shorthand, cannot stand in for keys.
    pub fn is_key_tag(self, byte: u8) -> bool {
        use RtonTag::*;
        let Ok(tag) = RtonTag::try_from(byte) else {
            return false;
        };
        match self {
            Self::Standard => matches!(
                tag,
                StringLatin1Direct
                    | StringUtf8Direct
                    | StringLatin1Definition
                    | StringLatin1Reference
                    | StringUtf8Definition
                    | StringUtf8Reference
            ),
            Self::Indexed => matches!(
                tag,
                IndexedLatin1StringDefinition
                    | IndexedLatin1StringReference
                    | IndexedUtf32StringDefinition
                    | IndexedUtf32StringReference
                    | IndexedLatin1StringDefinitionWithValueOffset
                    | IndexedLatin1StringReferenceWithValueOffset
                    | IndexedUtf32StringDefinitionWithValueOffset
                    | IndexedUtf32StringReferenceWithValueOffset
            ),
        }
    }
}

/// A decoded frame and its source string tables. Use this when converting a
/// frame directly or writing edits without changing untouched string widths.
/// The source tree stays immutable so hints cannot drift when a value is edited.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub(crate) version: FileVersion,
    pub(crate) value: Value,
    pub(crate) layout: Layout,
    source_len: usize,
}

impl Frame {
    /// Decode the same inputs accepted by [`crate::from_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (value, version, layout) = crate::de::read_frame(std::io::Cursor::new(bytes), true)?;
        Ok(Self {
            value,
            layout,
            version,
            source_len: bytes.len(),
        })
    }

    /// Version declared by the original header.
    pub fn version(&self) -> FileVersion {
        self.version
    }

    /// Borrow the source tree.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Discard the layout and take ownership of the source tree.
    pub fn into_value(self) -> Value {
        self.value
    }

    /// Convert the original frame to Indexed RTON, including spare array slots.
    pub fn to_indexed(&self) -> Result<Vec<u8>> {
        self.encode_indexed(false)
    }

    pub(crate) fn encode_indexed(&self, china: bool) -> Result<Vec<u8>> {
        // Bound the number of unused offsets declared by a small frame.
        let spare = self.source_len.max(64 * 1024 * 1024) / 4;
        crate::ser::indexed::encode(
            &self.value,
            &self.layout.capacities,
            &self.layout.styles,
            spare,
            china,
        )
    }

    /// Write current array lengths and canonical UTF-8. Reuse string forms
    /// only for unchanged fields whose positions can still be matched.
    pub fn encode_edited(&self, edited: &Value, target: FileVersion) -> Result<Vec<u8>> {
        let mut styles = Vec::new();
        if !self.layout.styles.is_empty() {
            align(
                &self.value,
                edited,
                &mut self.layout.styles.iter(),
                &mut styles,
            );
        }
        match target {
            FileVersion::Standard => crate::ser::encode_edited(edited, styles),
            FileVersion::Indexed => crate::ser::indexed::encode(edited, &[], &styles, 0, false),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Layout {
    pub capacities: Vec<usize>,
    pub issue: Option<Issue>,
    // Preorder includes object keys, excludes RTID and binary subfields.
    pub styles: Vec<Style>,
    count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Style {
    #[default]
    Auto,
    Direct,
    Wide,
    DirectWide,
    Asterisk,
}

impl Style {
    pub fn wide(self) -> bool {
        matches!(self, Self::Wide | Self::DirectWide)
    }
}

impl Layout {
    pub fn record(&mut self, tag: RtonTag) {
        use RtonTag::*;
        let style = match tag {
            StringLatin1Direct => Style::Direct,
            StringUtf8Direct => Style::DirectWide,
            StringAsterisk => Style::Asterisk,
            StringUtf8Definition
            | StringUtf8Reference
            | IndexedUtf32StringDefinition
            | IndexedUtf32StringReference
            | IndexedUtf32StringDefinitionWithValueOffset
            | IndexedUtf32StringReferenceWithValueOffset => Style::Wide,
            StringLatin1Definition
            | StringLatin1Reference
            | IndexedLatin1StringDefinition
            | IndexedLatin1StringReference
            | IndexedLatin1StringDefinitionWithValueOffset
            | IndexedLatin1StringReferenceWithValueOffset => Style::Auto,
            _ => return,
        };
        self.string(style);
    }

    fn string(&mut self, style: Style) {
        // Common single-table frames don't need to allocate any style data.
        if style != Style::Auto {
            self.styles.resize(self.count, Style::Auto);
            self.styles.push(style);
        }
        self.count += 1;
    }
}

fn slots(value: &Value) -> usize {
    match value {
        Value::Object(fields) => fields.len() + fields.iter().map(|(_, v)| slots(v)).sum::<usize>(),
        Value::Array(items) => items.iter().map(slots).sum(),
        Value::String(_) => 1,
        _ => 0,
    }
}

fn align(old: &Value, new: &Value, source: &mut std::slice::Iter<'_, Style>, out: &mut Vec<Style>) {
    if source.len() == 0 {
        return;
    }
    match (old, new) {
        (Value::Object(a), Value::Object(b))
            if a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0) =>
        {
            for ((_, before), (_, after)) in a.iter().zip(b) {
                if source.len() == 0 {
                    break;
                }
                out.push(source.next().copied().unwrap_or_default());
                align(before, after, source, out);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (before, after) in a.iter().zip(b) {
                if source.len() == 0 {
                    break;
                }
                align(before, after, source, out);
            }
        }
        (Value::String(a), Value::String(b)) if a == b => {
            out.push(source.next().copied().unwrap_or_default());
        }
        _ => {
            // A splice or changed key sequence invalidates positional hints
            // inside this subtree. Its siblings can still use theirs.
            if let Some(n) = slots(old).checked_sub(1) {
                source.nth(n);
            }
            if source.len() != 0 {
                out.resize(out.len() + slots(new), Style::Auto);
            }
        }
    }
}
