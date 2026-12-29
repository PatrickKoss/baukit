use thiserror::Error;

type Source = Box<dyn std::error::Error + Send + Sync>;

/// Why an [`ArchiveStore`](crate::ArchiveStore) call did not do what it was asked.
///
/// Only [`Self::NotFound`] says that an object is absent. Every other kind leaves open whether it exists.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ArchiveError {
    /// The caller passed a key, range or body that no store accepts. Nothing was sent.
    #[error("invalid archive input: {0}")]
    InvalidInput(&'static str),
    /// The store answered that it holds no object under this key.
    #[error("the archive holds no object under this key")]
    NotFound,
    /// An object already has this key. The store kept it unchanged.
    #[error("the archive already holds an object under this key")]
    AlreadyExists,
    /// The object ends before the requested range does.
    #[error("the requested range reaches past the end of the archived object")]
    OutOfRange,
    /// The store sent fewer or more bytes than the range has.
    #[error("the archive returned {received} of {expected} bytes")]
    Incomplete {
        /// Bytes in the requested range.
        expected: u64,
        /// Bytes that arrived.
        received: u64,
    },
    /// The object is not the one the digest was taken from.
    #[error("the archived object does not match its digest")]
    DigestMismatch,
    /// The store refused the credentials or their rights.
    #[error("the archive refused the credentials or their rights")]
    Denied(#[source] Source),
    /// The store did not answer, was overloaded or failed. The outcome of a write or deletion is unknown.
    ///
    /// It can also take effect after the call has ended. A successful deletion right after such a write
    /// does not prove that the key stays empty.
    #[error("the archive is unavailable")]
    Unavailable(#[source] Source),
    /// The store answered in a way that a retry does not change, such as for a bucket that does not exist.
    #[error("the archive answered unexpectedly")]
    Unexpected(#[source] Source),
}
