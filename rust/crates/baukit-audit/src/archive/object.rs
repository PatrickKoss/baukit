use std::ops::Range;

use bytes::Bytes;
use sha2::{Digest as _, Sha256};

use crate::{ArchiveError, Hash};

/// Length and SHA-256 of a whole object, taken from the bytes before they are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArchiveDigest {
    /// Bytes in the object.
    pub length: u64,
    /// SHA-256 of all bytes.
    pub sha256: Hash,
}

impl ArchiveDigest {
    #[must_use]
    pub fn of(body: &[u8]) -> Self {
        Self {
            length: byte_count(body),
            sha256: Sha256::digest(body).into(),
        }
    }
}

/// The bytes of one range, exactly as many as were asked for, and the length of the whole object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchivePart {
    bytes: Bytes,
    object_length: u64,
}

impl ArchivePart {
    /// Checks what a store returned for `range`. Adapters build every answer here, so a short read
    /// can't reach a caller as a success.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::OutOfRange`] when `range` ends past `object_length`, and
    /// [`ArchiveError::Incomplete`] when `bytes` has another length than `range`.
    pub fn new(range: &Range<u64>, object_length: u64, bytes: Bytes) -> Result<Self, ArchiveError> {
        if range.end > object_length {
            return Err(ArchiveError::OutOfRange);
        }
        let expected = range.end.saturating_sub(range.start);
        let received = byte_count(&bytes);
        if received != expected {
            return Err(ArchiveError::Incomplete { expected, received });
        }
        Ok(Self {
            bytes,
            object_length,
        })
    }

    #[must_use]
    pub const fn bytes(&self) -> &Bytes {
        &self.bytes
    }

    #[must_use]
    pub fn into_bytes(self) -> Bytes {
        self.bytes
    }

    /// Bytes in the whole object, not only in this part.
    #[must_use]
    pub const fn object_length(&self) -> u64 {
        self.object_length
    }
}

pub(super) fn byte_count(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}
