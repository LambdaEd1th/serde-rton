//! Wide strings are counted in wire units. A four-byte UTF-8 scalar is one
//! unit. A CESU-8 surrogate pair takes two units and produces one scalar.

use std::io::Read;

use byteorder::ReadBytesExt;

use crate::{Error, Result};

/// Decode a standard `82` or `92` payload without the two length VarInts.
/// The returned count is the number of source bytes consumed. A trailing
/// tag is never part of the result. RTID strings use strict UTF-8 separately.
pub(super) fn read_wide_string(reader: &mut impl Read, units: u64) -> Result<(String, u64)> {
    decode(reader, units, true)
}

pub(super) fn decode(
    reader: &mut impl Read,
    mut units: u64,
    combine_surrogate_pairs: bool,
) -> Result<(String, u64)> {
    let mut text = String::with_capacity(units.min(4096) as usize);
    let mut bytes_consumed = 0;
    let mut buf = [0; 4];
    while units > 0 {
        units -= 1;
        buf[0] = reader.read_u8()?;
        let width = match buf[0] {
            0x00..=0x7f => {
                text.push(char::from(buf[0]));
                bytes_consumed += 1;
                continue;
            }
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            first => return Err(Error::InvalidUtf8StartByte(first)),
        };
        reader.read_exact(&mut buf[1..width])?;
        bytes_consumed += width as u64;
        if combine_surrogate_pairs
            && units != 0
            && matches!(buf, [0xed, 0xa0..=0xaf, 0x80..=0xbf, _])
        {
            let mut next = [0; 3];
            reader.read_exact(&mut next)?;
            if let Some(ch) = decode_surrogate_pair(&buf[..3], &next) {
                text.push(ch);
                units -= 1;
                bytes_consumed += 3;
                continue;
            }
        }
        match std::str::from_utf8(&buf[..width]) {
            Ok(ch) => text.push_str(ch),
            // Keep the original error type for malformed UTF-8.
            Err(_) => text.push_str(&String::from_utf8(buf[..width].to_vec())?),
        }
    }
    Ok((text, bytes_consumed))
}

fn decode_surrogate_pair(high: &[u8], low: &[u8]) -> Option<char> {
    let [0xed, hi @ 0xa0..=0xaf, lo @ 0x80..=0xbf] = *high else {
        return None;
    };
    let [0xed, hi2 @ 0xb0..=0xbf, lo2 @ 0x80..=0xbf] = *low else {
        return None;
    };
    let half = |a: u8, b: u8| (u32::from(a & 15) << 6) | u32::from(b & 63);
    char::from_u32(0x10000 + (half(hi, lo) << 10) + half(hi2, lo2))
}

/// Preview a bounded range of a wide string, combining valid pairs and
/// rendering malformed bytes with replacement characters. Never use this
/// lossy variant to store a value.
pub fn preview_wide_string(mut bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    let mut out = String::new();
    while let Some((i, ch)) = bytes
        .windows(6)
        .enumerate()
        .find_map(|(i, w)| decode_surrogate_pair(&w[..3], &w[3..]).map(|ch| (i, ch)))
    {
        out.push_str(&String::from_utf8_lossy(&bytes[..i]));
        out.push(ch);
        bytes = &bytes[i + 6..];
    }
    out.push_str(&String::from_utf8_lossy(bytes));
    out
}
