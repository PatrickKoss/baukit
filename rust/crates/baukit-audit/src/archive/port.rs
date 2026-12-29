use std::ops::Range;

use bytes::Bytes;

use crate::{ArchiveDigest, ArchiveError, ArchiveKey, ArchivePart};

/// Object storage for archived entries. An object is written once, read and deleted, never changed.
///
/// A caller that deletes the original afterwards takes an [`ArchiveDigest`] of the body, calls
/// [`Self::put`] and then [`Self::read_verified`]. A successful `put` alone does not prove that the
/// object can be read back.
pub trait ArchiveStore: Send + Sync {
    /// Stores `body` under a key that has no object yet.
    ///
    /// Fails with [`ArchiveError::AlreadyExists`] when the key is taken, also by an earlier attempt of
    /// the same caller whose answer got lost, and with [`ArchiveError::InvalidInput`] for an empty body
    /// or one the store could not return in one read.
    ///
    /// Of two calls with one key at the same time only one succeeds. The archive job relies on that to keep a
    /// store to one database, and does not start on a store that replaces the object instead.
    ///
    /// After [`ArchiveError::Unavailable`] the object can still appear later, also after a
    /// [`Self::delete`] of the same key that succeeded in between.
    fn put(
        &self,
        key: &ArchiveKey,
        body: Bytes,
    ) -> impl Future<Output = Result<(), ArchiveError>> + Send;

    /// Reads the bytes of `range`, all of them or none.
    ///
    /// Fails with [`ArchiveError::NotFound`] only when the store answered that the object is absent,
    /// with [`ArchiveError::OutOfRange`] when the object ends before `range` does, and with
    /// [`ArchiveError::InvalidInput`] for an empty range. Implementations return through
    /// [`ArchivePart::new`], which refuses an answer of another length.
    fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> impl Future<Output = Result<ArchivePart, ArchiveError>> + Send;

    /// Deletes the object. Succeeds when the key has none, so a repeated call is no error.
    ///
    /// Any answer that does not say so, such as a missing bucket, is an error. Success says that the key
    /// had no object at that moment. A [`Self::put`] that ended with [`ArchiveError::Unavailable`] can
    /// still fill it afterwards.
    fn delete(&self, key: &ArchiveKey) -> impl Future<Output = Result<(), ArchiveError>> + Send;

    /// Reads the whole object and returns it only when its length and SHA-256 are `expected`.
    ///
    /// Fails with [`ArchiveError::DigestMismatch`] for a shorter, longer or changed object, and
    /// otherwise like [`Self::read_range`].
    fn read_verified(
        &self,
        key: &ArchiveKey,
        expected: &ArchiveDigest,
    ) -> impl Future<Output = Result<Bytes, ArchiveError>> + Send {
        async move {
            let part = match self.read_range(key, 0..expected.length).await {
                Err(ArchiveError::OutOfRange) => return Err(ArchiveError::DigestMismatch),
                other => other?,
            };
            let whole = part.object_length() == expected.length;
            if !whole || ArchiveDigest::of(part.bytes()) != *expected {
                return Err(ArchiveError::DigestMismatch);
            }
            Ok(part.into_bytes())
        }
    }
}
