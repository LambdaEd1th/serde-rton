//! Opt-in checks for conversion from Standard to Indexed RTON in PvZ2 China.
//!
//! Ordinary reads remain permissive. Width and framing problems prevent
//! export through this module. Text ambiguities are advisory only.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{FileVersion, Frame, Result, Rtid, Value};

/// A field path (including duplicate occurrences) or a frame-relative byte
/// offset identifies the first incompatible input.
#[derive(Clone, Debug, PartialEq, Eq, Error, Serialize, Deserialize)]
pub enum Issue {
    #[error("The China converter requires Standard RTON input")]
    ExpectedStandardFrame,
    #[error("The China converter requires an object as the root value")]
    ExpectedObjectRoot,
    #[error("Wide string at byte {offset} declares {declared} bytes, consumed {actual}")]
    WideByteLengthMismatch {
        offset: u64,
        declared: u64,
        actual: u64,
    },
    #[error("Array ending at byte {offset} declares {declared} elements, found {actual}")]
    ArrayCountMismatch {
        offset: u64,
        declared: usize,
        actual: usize,
    },
    #[error("UID slot {value} exceeds u32 at {path}")]
    UidSlotOutOfRange { path: String, value: u64 },
    #[error("UID generation {value} exceeds u32 at {path}")]
    UidGenerationOutOfRange { path: String, value: u64 },
    #[error("The China client can interpret the RTID text at {path} differently")]
    AmbiguousRtid { path: String },
    #[error("PvZ2 can read runtime handle syntax as null or an alias")]
    RuntimeHandleSyntax,
    #[error("Indexed display may stop at an embedded NUL at {path}")]
    EmbeddedNul { path: String },
    #[error("Indexed does not store the standard binary marker at {path}")]
    BinaryMarker { path: String },
}

/// Deserialize a [`Value`] and record runtime colon forms that would
/// otherwise be indistinguishable after parsing.
/// Escapes are handled by the text deserializer. Keys are never interpreted.
#[derive(Debug)]
pub struct Text {
    /// The same tree produced by deserializing [`Value`] directly.
    pub value: Value,
    /// A value token used runtime handle syntax, even if it became null or an alias.
    pub has_runtime_handle_syntax: bool,
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        use serde::de::DeserializeSeed;
        let saw_runtime_handle_syntax = std::cell::Cell::new(false);
        let value = crate::value::Input::Text(Some(&saw_runtime_handle_syntax)).deserialize(d)?;
        Ok(Self {
            value,
            has_runtime_handle_syntax: saw_runtime_handle_syntax.get(),
        })
    }
}

/// Check numeric representability before writing a newly constructed tree.
/// Neither the UID slot nor its generation is truncated.
pub fn validate_value(value: &Value) -> std::result::Result<(), Issue> {
    if !matches!(value, Value::Object(_)) {
        return Err(Issue::ExpectedObjectRoot);
    }
    scan(value, &mut Vec::new(), false).map_or(Ok(()), Err)
}

/// Report the first display or text-round-trip concern without changing the tree.
pub fn first_warning(value: &Value) -> Option<Issue> {
    scan(value, &mut Vec::new(), true)
}

/// The highest priority diagnostic for an editor with no explicit
/// target. An out-of-range field takes precedence over display warnings.
pub fn diagnostic(value: &Value) -> Option<Issue> {
    scan(value, &mut Vec::new(), false).or_else(|| first_warning(value))
}

/// Check a complete standard input against the China converter's requirements.
pub fn validate_frame(bytes: &[u8]) -> Result<()> {
    Frame::from_bytes(bytes)?.validate_china()
}

/// Convert a checked standard frame. Only this opt-in path applies the
/// client's zero-UID and empty-table normalizations.
pub fn transcode_to_indexed(bytes: &[u8]) -> Result<Vec<u8>> {
    let frame = Frame::from_bytes(bytes)?;
    frame.validate_china()?;
    frame.encode_indexed(true)
}

impl Frame {
    /// Return the first framing issue without rejecting a permissively read file.
    pub fn china_layout_issue(&self) -> Option<&Issue> {
        self.layout.issue.as_ref()
    }

    /// Validate this standard frame and its RTID widths.
    pub fn validate_china(&self) -> Result<()> {
        if self.version != FileVersion::Standard {
            return Err(Issue::ExpectedStandardFrame.into());
        }
        if let Some(issue) = self.china_layout_issue() {
            return Err(issue.clone().into());
        }
        Ok(validate_value(&self.value)?)
    }
}

enum Step<'a> {
    Index(usize),
    Key(&'a [(String, Value)], usize),
}

fn path(steps: &[Step<'_>]) -> String {
    use std::fmt::Write as _;
    let mut out = "$".to_owned();
    for step in steps {
        match *step {
            Step::Index(i) => {
                let _ = write!(out, "[{i}]");
            }
            Step::Key(fields, i) => {
                let key = &fields[i].0;
                let _ = write!(out, "[{key:?}]");
                let previous = fields[..i].iter().filter(|(k, _)| k == key).count();
                if previous > 0 {
                    let _ = write!(out, "#{}", previous + 1);
                }
            }
        }
    }
    out
}

fn scan<'a>(value: &'a Value, steps: &mut Vec<Step<'a>>, warnings_only: bool) -> Option<Issue> {
    match value {
        Value::Object(fields) => {
            for (i, (key, child)) in fields.iter().enumerate() {
                steps.push(Step::Key(fields, i));
                if warnings_only && key.contains('\0') {
                    return Some(Issue::EmbeddedNul { path: path(steps) });
                }
                if let Some(issue) = scan(child, steps, warnings_only) {
                    return Some(issue);
                }
                steps.pop();
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter().enumerate() {
                steps.push(Step::Index(i));
                if let Some(issue) = scan(child, steps, warnings_only) {
                    return Some(issue);
                }
                steps.pop();
            }
        }
        Value::Rtid(Rtid::Uid {
            slot, generation, ..
        }) if !warnings_only => {
            if *slot > u64::from(u32::MAX) {
                return Some(Issue::UidSlotOutOfRange {
                    path: path(steps),
                    value: *slot,
                });
            }
            if *generation > u64::from(u32::MAX) {
                return Some(Issue::UidGenerationOutOfRange {
                    path: path(steps),
                    value: *generation,
                });
            }
        }
        Value::Rtid(Rtid::Uid {
            table_name: Some(table),
            ..
        }) if warnings_only && table.is_empty() => {
            return Some(Issue::AmbiguousRtid { path: path(steps) });
        }
        Value::Rtid(Rtid::Alias { alias, table })
            if warnings_only
                && (table.is_empty()
                    || alias.starts_with(|c: char| c.is_ascii_digit() || c == ':')) =>
        {
            return Some(Issue::AmbiguousRtid { path: path(steps) });
        }
        Value::String(s) if warnings_only && s.contains('\0') => {
            return Some(Issue::EmbeddedNul { path: path(steps) });
        }
        Value::BinaryField(b)
            if warnings_only && b.standard_marker().is_some_and(|marker| marker != 0) =>
        {
            return Some(Issue::BinaryMarker { path: path(steps) });
        }
        _ => {}
    }
    None
}
