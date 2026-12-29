use baukit_credential_vault::managed::ManagedKeyError;
use jiff::Timestamp;
use thiserror::Error;

use super::SegmentError;
use crate::{ActivityError, ArchiveError, AuditError};

/// Why the archive did not start, or why a run ended early. Every entry it did not archive is still in
/// PostgreSQL.
#[derive(Debug, Error)]
pub enum AuditArchiveError {
    #[error("an archive store is configured, but the database does not have the migration {0}")]
    MissingMigration(&'static str),
    #[error("the login of the archive job has no right to {0}")]
    MissingRight(String),
    #[error("audit entries must be kept for more than {0} days to use the archive")]
    RetentionTooShort(i32),
    #[error("both archive stores are the same, so there is no second copy")]
    SameStore,
    /// Another database uses the store, or the store lost what this one wrote. Nothing was written or deleted.
    #[error("the archive store {store} does not belong to this database: {reason}")]
    NotTheOwner { store: String, reason: &'static str },
    #[error("the archive store {0} replaces an object when its name is taken")]
    ReplacesObjects(String),
    /// The database moved or was restored, so another copy of it may still use the stores.
    #[error("the archive waits until {until}, because the database moved or was restored")]
    Waiting { until: Timestamp },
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
            | Self::MissingRight(_)
            | Self::RetentionTooShort(_)
            | Self::Waiting { .. }
            | Self::SameStore
            | Self::NotTheOwner { .. }
            | Self::ReplacesObjects(_) => true,
            Self::Overdue
            | Self::Archive(_)
            | Self::UnknownStore
            | Self::Segment(_)
            | Self::Audit(_)
            | Self::Activity(_)
            | Self::Keys(_) => false,
        }
    }

    /// Whether the store failed or was too slow. One that does so for each chain is not worth the next try.
    pub(super) const fn is_store_failure(&self) -> bool {
        match self {
            Self::Overdue => true,
            Self::Archive(error) => !matches!(error, ArchiveError::InvalidInput(_)),
            _ => false,
        }
    }

    /// Whether the archive must not use its stores until a person looked at them.
    pub(super) const fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::SameStore | Self::NotTheOwner { .. } | Self::ReplacesObjects(_)
        )
    }
}
