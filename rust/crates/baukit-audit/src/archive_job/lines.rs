use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::SegmentError;
use crate::Hash;

const NEWLINE: u8 = b'\n';
const MAX_SHOWN_FORMAT: usize = 64;

#[derive(Deserialize)]
struct Format {
    format: String,
}

pub(super) fn push_line<T: Serialize>(out: &mut Vec<u8>, line: &T) -> Result<(), SegmentError> {
    serde_json::to_writer(&mut *out, line)
        .map_err(|_| SegmentError::Malformed("a line is not JSON"))?;
    out.push(NEWLINE);
    Ok(())
}

/// Reads the first line, whose `format` must be `expected`, and gives the lines after it.
pub(super) fn read_first<'a, T: DeserializeOwned>(
    bytes: &'a [u8],
    expected: &str,
) -> Result<(T, impl Iterator<Item = &'a [u8]> + use<'a, T>), SegmentError> {
    let whole = bytes
        .strip_suffix(&[NEWLINE])
        .ok_or(SegmentError::Malformed("the last line has no end"))?;
    let mut lines = whole.split(|byte| *byte == NEWLINE);
    let first = lines.next().unwrap_or_default();
    let Format { format } = read_line(first)?;
    if format != expected {
        let shown = format.chars().take(MAX_SHOWN_FORMAT).collect();
        return Err(SegmentError::UnknownFormat(shown));
    }
    Ok((read_line(first)?, lines))
}

pub(super) fn read_line<T: DeserializeOwned>(line: &[u8]) -> Result<T, SegmentError> {
    serde_json::from_slice(line).map_err(|_| SegmentError::Malformed("a line has unknown content"))
}

/// Writes a hash as 64 lowercase hex digits.
pub(super) mod hex {
    use std::fmt::Write as _;

    use serde::{Deserialize as _, Deserializer, Serializer, de::Error as _};

    use super::Hash;

    const DIGITS_PER_BYTE: usize = 2;
    const RADIX: u32 = 16;

    pub(in super::super) fn serialize<S: Serializer>(
        hash: &Hash,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut text = String::with_capacity(hash.len() * DIGITS_PER_BYTE);
        for byte in hash {
            write!(text, "{byte:02x}").map_err(serde::ser::Error::custom)?;
        }
        serializer.serialize_str(&text)
    }

    pub(in super::super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Hash, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| D::Error::custom("a hash is not 64 lowercase hex digits"))
    }

    fn parse(text: &str) -> Option<Hash> {
        let is_digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        if !text.bytes().all(is_digit) {
            return None;
        }
        let bytes = text
            .as_bytes()
            .chunks(DIGITS_PER_BYTE)
            .map(|pair| {
                let pair = std::str::from_utf8(pair).ok()?;
                (pair.len() == DIGITS_PER_BYTE).then(|| u8::from_str_radix(pair, RADIX).ok())?
            })
            .collect::<Option<Vec<u8>>>()?;
        Hash::try_from(bytes).ok()
    }
}
