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

    pub(super) fn parse(value: &str) -> Option<Self> {
        AuditChain::ALL
            .into_iter()
            .map(Self::Chain)
            .chain([Self::Activity])
            .find(|kind| kind.as_str() == value)
    }

    /// Every object that a segment of this kind can have.
    pub(super) fn parts(self) -> Vec<SegmentPart> {
        match self {
            Self::Chain(_) => DataClass::ALL
                .into_iter()
                .map(SegmentPart::Payloads)
                .chain([SegmentPart::Headers])
                .collect(),
            Self::Activity => vec![SegmentPart::Blocks],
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
        Ok(Self {
            part,
            key: object_key(kind, segment, part)?,
            digest: ArchiveDigest::of(&body),
            body: Bytes::from(body),
        })
    }
}

pub(super) fn object_key(
    kind: SegmentKind,
    segment: Uuid,
    part: SegmentPart,
) -> Result<ArchiveKey, ArchiveError> {
    ArchiveKey::new(&format!("{}/{segment}/{}", kind.as_str(), part.as_str()))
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
