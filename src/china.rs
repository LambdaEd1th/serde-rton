//! Opt-in checks for the PvZ2 China standard-to-Compact converter.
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
    #[error("China RTON requires an implicit standard root at byte 8")]
    Root,
    #[error("Expected a string key at byte {offset}, found tag {tag:#04x}")]
    Key { offset: u64, tag: u8 },
    #[error("Wide string at byte {offset} declares {declared} bytes, consumed {actual}")]
    Length {
        offset: u64,
        declared: u64,
        actual: u64,
    },
    #[error("Array ending at byte {offset} declares {declared} elements, found {actual}")]
    Array {
        offset: u64,
        declared: usize,
        actual: usize,
    },
    #[error("RTID group {value} exceeds u32 at {path}")]
    Group { path: String, value: u64 },
    #[error("RTID id {value} exceeds u32 at {path}")]
    Id { path: String, value: u64 },
    #[error("The China client can interpret the RTID text at {path} differently")]
    AmbiguousRtid { path: String },
    #[error("The China JSON reader may treat runtime RTID(:...) syntax as null")]
    RuntimeRtid,
    #[error("Compact display may stop at an embedded NUL at {path}")]
    EmbeddedNul { path: String },
    #[error("Compact does not store the standard binary marker at {path}")]
    BinaryMarker { path: String },
}

/// Deserialize client-style text as [`crate::Pvz2`] while remembering
/// runtime colon forms that cannot be distinguished after parsing.
/// Escapes are handled by the text deserializer. Keys are never interpreted.
#[derive(Debug)]
pub struct Text {
    /// Tree with the same typed values as `Pvz2<Value>`.
    pub value: Value,
    /// At least one parsed value used a runtime colon spelling.
    pub runtime_rtid: bool,
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        use serde::de::DeserializeSeed;
        let runtime = std::cell::Cell::new(false);
        let value = crate::value::Input::Pvz2(Some(&runtime)).deserialize(d)?;
        Ok(Self {
            value,
            runtime_rtid: runtime.get(),
        })
    }
}

/// Check numeric representability before writing a newly constructed tree.
/// No ID or group is truncated.
pub fn validate_value(value: &Value) -> std::result::Result<(), Issue> {
    if !matches!(value, Value::Object(_)) {
        return Err(Issue::Root);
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
/// client's zero-UID and empty-parent normalizations.
pub fn transcode_to_compact(bytes: &[u8]) -> Result<Vec<u8>> {
    let frame = Frame::from_bytes(bytes)?;
    frame.validate_china()?;
    frame.encode_compact(true)
}

impl Frame {
    /// Return the first framing issue without rejecting a permissively read file.
    pub fn china_layout_issue(&self) -> Option<&Issue> {
        self.layout.issue.as_ref()
    }

    /// Validate this standard frame and its RTID widths.
    pub fn validate_china(&self) -> Result<()> {
        if self.version != FileVersion::Standard {
            return Err(Issue::Root.into());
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

fn scan<'a>(value: &'a Value, steps: &mut Vec<Step<'a>>, warnings: bool) -> Option<Issue> {
    match value {
        Value::Object(fields) => {
            for (i, (key, child)) in fields.iter().enumerate() {
                steps.push(Step::Key(fields, i));
                if warnings && key.contains('\0') {
                    return Some(Issue::EmbeddedNul { path: path(steps) });
                }
                if let Some(issue) = scan(child, steps, warnings) {
                    return Some(issue);
                }
                steps.pop();
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter().enumerate() {
                steps.push(Step::Index(i));
                if let Some(issue) = scan(child, steps, warnings) {
                    return Some(issue);
                }
                steps.pop();
            }
        }
        Value::Rtid(Rtid::Uid { group, id, .. }) if !warnings => {
            if *group > u64::from(u32::MAX) {
                return Some(Issue::Group {
                    path: path(steps),
                    value: *group,
                });
            }
            if *id > u64::from(u32::MAX) {
                return Some(Issue::Id {
                    path: path(steps),
                    value: *id,
                });
            }
        }
        Value::Rtid(Rtid::Raw { name, parent })
            if warnings
                && (parent.is_empty()
                    || name.starts_with(|c: char| c.is_ascii_digit() || c == ':')) =>
        {
            return Some(Issue::AmbiguousRtid { path: path(steps) });
        }
        Value::String(s) if warnings && s.contains('\0') => {
            return Some(Issue::EmbeddedNul { path: path(steps) });
        }
        Value::BinaryField(b) if warnings && b.marker != 0 && b.description.is_some() => {
            return Some(Issue::BinaryMarker { path: path(steps) });
        }
        _ => {}
    }
    None
}
