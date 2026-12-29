use baukit_credential_vault::CredentialVaultError;
use bytes::Bytes;
use thiserror::Error;
use uuid::Uuid;

use crate::{
    ArchiveDigest, ArchiveError, ArchiveKey, AuditChain, AuditError, ChainBreak, DataClass,
    VerifyError,
};

/// What a segment holds. It is the first part of the names of its objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SegmentKind {
    Chain(AuditChain),
    Activity,
}

impl SegmentKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chain(chain) => chain.as_str(),
            Self::Activity => "activity",
        }
    }
}

/// One object of a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SegmentPart {
    /// The entries of a chain without their payloads.
    Headers,
    /// The payloads of one class, which go when that class expires.
    Payloads(DataClass),
    /// The sealed block of each activity feed.
    Blocks,
}

impl SegmentPart {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Headers => "headers",
            Self::Payloads(class) => class.as_str(),
            Self::Blocks => "blocks",
        }
    }
}

/// The bytes of one object, its name and the digest to read it back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentObject {
    pub part: SegmentPart,
    pub key: ArchiveKey,
    pub digest: ArchiveDigest,
    pub body: Bytes,
}

impl SegmentObject {
    pub(super) fn new(
        kind: SegmentKind,
        segment: Uuid,
        part: SegmentPart,
        body: Vec<u8>,
    ) -> Result<Self, SegmentError> {
        let key = ArchiveKey::new(&format!("{}/{segment}/{}", kind.as_str(), part.as_str()))?;
        Ok(Self {
            part,
            key,
            digest: ArchiveDigest::of(&body),
            body: Bytes::from(body),
        })
    }
}

/// Why entries do not form a segment, or why bytes from the archive are not one.
#[derive(Debug, Error)]
pub enum SegmentError {
    #[error("not a readable segment: {0}")]
    Malformed(&'static str),
    #[error("the segment has the unknown format {0:?}")]
    UnknownFormat(String),
    #[error(transparent)]
    Break(#[from] ChainBreak),
    #[error(transparent)]
    Audit(#[from] AuditError),
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error("a block of the activity log could not be sealed or opened")]
    Seal(#[from] CredentialVaultError),
}

impl From<VerifyError> for SegmentError {
    fn from(error: VerifyError) -> Self {
        match error {
            VerifyError::Break(broken) => Self::Break(broken),
            VerifyError::Audit(error) => Self::Audit(error),
        }
    }
}
