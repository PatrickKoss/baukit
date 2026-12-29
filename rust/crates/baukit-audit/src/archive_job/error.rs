use baukit_credential_vault::managed::ManagedKeyError;
use thiserror::Error;

use super::SegmentError;
use crate::{ActivityError, ArchiveError, AuditError};

/// Why the archive did not start, or why a run ended early. Every entry it did not archive is still in
/// PostgreSQL.
#[derive(Debug, Error)]
pub enum AuditArchiveError {
    #[error("an archive store is configured, but the database does not have the migration {0}")]
    MissingMigration(&'static str),
    #[error("audit entries must be kept for more than {0} days to use the archive")]
    RetentionTooShort(i32),
    #[error("both archive stores are the same, so there is no second copy")]
    SameStore,
    #[error("a segment has its copies in a store that is not configured")]
    UnknownStore,
    #[error("the run did not finish before its deadline")]
    Overdue,
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error(transparent)]
    Segment(#[from] SegmentError),
    #[error(transparent)]
    Audit(#[from] AuditError),
    #[error(transparent)]
    Activity(#[from] ActivityError),
    #[error("the keys of the activity feeds are not available")]
    Keys(#[from] ManagedKeyError),
}

impl From<sqlx::Error> for AuditArchiveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Audit(error.into())
    }
}

impl AuditArchiveError {
    /// Whether the next chain would fail for the same reason.
    pub(super) const fn stops_the_job(&self) -> bool {
        match self {
            Self::MissingMigration(_)
            | Self::RetentionTooShort(_)
            | Self::SameStore
            | Self::Overdue => true,
            Self::Archive(error) => !matches!(error, ArchiveError::InvalidInput(_)),
            Self::UnknownStore
            | Self::Segment(_)
            | Self::Audit(_)
            | Self::Activity(_)
            | Self::Keys(_) => false,
        }
    }
}
