use std::fmt;

use crate::ArchiveError;

const MAX_KEY_LEN: usize = 512;

/// The name of one archived object: segments of `A-Z a-z 0-9 . _ -` joined by `/`, such as
/// `chain/0198c1/headers`.
///
/// No segment is empty or starts with a dot, so a key means the same object in every store and in
/// every URL.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArchiveKey(String);

impl ArchiveKey {
    /// # Errors
    ///
    /// [`ArchiveError::InvalidInput`] when `value` is empty, longer than 512 bytes, or has a segment
    /// that is empty, starts with a dot or holds another character.
    pub fn new(value: &str) -> Result<Self, ArchiveError> {
        if value.is_empty() || value.len() > MAX_KEY_LEN {
            return Err(ArchiveError::InvalidInput(
                "archive key must be 1 to 512 bytes",
            ));
        }
        if !value.split('/').all(is_segment) {
            return Err(ArchiveError::InvalidInput(
                "archive key segments must hold A-Z a-z 0-9 . _ - and not start with a dot",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ArchiveKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn is_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment.starts_with('.')
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}
