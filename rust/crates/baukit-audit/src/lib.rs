//! Tamper-evident audit log on PostgreSQL with hash chains per tenant. The README documents the
//! canonical encoding, the database guards and retention.

#[cfg(feature = "activity")]
mod activity;
#[cfg(feature = "archive")]
mod archive;
#[cfg(feature = "archive-job")]
mod archive_job;
mod canonical;
mod chain;
mod confidential;
mod emit;
mod error;
mod event;
mod expiry;
#[cfg(feature = "maintenance")]
mod job;
#[cfg(feature = "test-support")]
mod memory;
#[cfg(feature = "maintenance")]
mod pass;
mod payload;
mod port;
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
mod postgres_events;
#[cfg(feature = "maintenance")]
mod purge;
#[cfg(feature = "test-support")]
mod recording;
mod retention;
mod tenant_chain;
#[cfg(all(test, feature = "postgres"))]
#[path = "../tests/support/migrations.rs"]
mod test_migrations;
#[cfg(feature = "maintenance")]
mod verify;

#[cfg(feature = "activity")]
pub use activity::{
    ACTIVITY_REQUEST_LIMIT, ACTIVITY_REQUEST_WINDOW, ACTIVITY_RESULT_LIFE, ACTIVITY_RETENTION,
    ActivityAction, ActivityActor, ActivityDecision, ActivityEntry, ActivityError, ActivityFilter,
    ActivityLog, ActivityPeriod, ActivityRequest, ActivityRequestError, ActivityRequestState,
    ActivityRequester, ActivityRequests, ActivityResultPage, AffectedAccount, FeedOwner,
    MAX_ACTIVITY_ACTIONS, MAX_ACTIVITY_PERIOD, NewActivity, RecordedActor, SecurityActivity,
    ViaFilter, activity_purges,
};
#[cfg(all(feature = "activity", feature = "test-support"))]
pub use activity::{MemoryActivityLog, MemoryActivityRequests};
#[cfg(all(feature = "activity", feature = "postgres"))]
pub use activity::{PostgresActivityLog, TransactionalActivityLog};
#[cfg(all(feature = "archive", feature = "test-support"))]
pub use archive::{ArchiveConformanceError, MemoryArchiveStore, check_archive_store_conformance};
#[cfg(feature = "archive")]
pub use archive::{ArchiveDigest, ArchiveError, ArchiveKey, ArchivePart, ArchiveStore};
#[cfg(feature = "archive-job")]
pub use archive_job::{
    ACTIVITY_REQUEST_JOB_TYPE, ARCHIVE_BROKEN_CHAINS_METRIC, ARCHIVE_CLAIMED_METRIC,
    ARCHIVE_JOB_TYPE, ARCHIVE_LAST_VERIFIED_METRIC, ARCHIVE_OLDEST_DUE_METRIC,
    ARCHIVE_OLDEST_DUE_UPDATED_METRIC, ARCHIVE_OLDEST_HELD_METRIC,
    ARCHIVE_OLDEST_HELD_UPDATED_METRIC, ARCHIVE_REFUSED_METRIC, ARCHIVE_RUNS_METRIC,
    ActivityArchive, ActivityBlock, ActivityFeedKeyRows, ActivityRequestJob, ActivityRequestNotice,
    ActivitySegment, ActivityStretch, ArchiveStores, ArchivedActivity, ArchivedActor,
    ArchivedChains, ArchivedFeeds, AuditArchive, AuditArchiveError, AuditArchiveJob, ChainSegment,
    NamedStore, PostgresActivityRequests, RemovedFromArchive, SegmentError, SegmentKind,
    SegmentObject, SegmentPart, StoreId, VerifiedArchives, activity_request_purges,
    open_activity_block,
};
pub use canonical::{
    EntryHeader, GENESIS, Hash, chain_hash, entry_bytes, payload_bytes, payload_digest,
};
pub use chain::{ChainBreak, ChainHead, ChainVerifier, StoredEntry, VerifyError};
pub use confidential::{Confidential, ConfidentialRead};
#[cfg(feature = "postgres")]
pub use emit::TransactionalAuditEvents;
pub use emit::{
    AuditAction, AuditEvents, ChangedBilling, ChangedClientGrant, ChangedConsent, NoAuditEvents,
};
pub use error::AuditError;
pub use event::{
    Actor, AuditEvent, BillingChange, BillingReference, Code, ConsentChange, DataClass,
    EVENT_VERSION, GrantChange, LoginMethod, MAX_CODE_LEN, Outcome, RoleChange, SubjectRef,
    TenantId, Via,
};
#[cfg(feature = "maintenance")]
pub use job::{AuditMaintenanceJob, MAINTENANCE_JOB_TYPE};
#[cfg(feature = "test-support")]
pub use memory::MemoryAuditLog;
pub use port::AuditLog;
#[cfg(feature = "postgres")]
pub use postgres::{PostgresAuditLog, append_in_transaction};
#[cfg(feature = "postgres")]
pub use postgres_events::PostgresAuditEvents;
#[cfg(feature = "maintenance")]
pub use purge::purges;
#[cfg(feature = "test-support")]
pub use recording::{RecordedAction, RecordingAuditEvents};
pub use retention::{
    RetentionBatch, RetentionCursor, RetentionOutcome, RetentionPolicy, RetentionWork,
};
pub use tenant_chain::AuditChain;
#[cfg(feature = "maintenance")]
pub use verify::{
    BROKEN_TENANTS_METRIC, ChainVerification, LAST_VERIFIED_METRIC, TenantVerification,
    VERIFICATIONS_METRIC, VerificationSummary, describe_metrics,
};

/// The schema migration: tables, the append-only triggers and the subject pseudonyms.
pub const POSTGRES_MIGRATION_SQL: &str = include_str!("../migrations/0001_baukit_audit.sql");

/// Reference migration to copy after [`POSTGRES_MIGRATION_SQL`]: the feeds and entries of the
/// `activity` feature.
#[cfg(feature = "activity")]
pub const POSTGRES_ACTIVITY_MIGRATION_SQL: &str =
    include_str!("../migrations/0002_baukit_activity.sql");

/// Reference migration to copy after [`POSTGRES_ACTIVITY_MIGRATION_SQL`]: the owner's answer to an
/// agent that had to ask first.
#[cfg(feature = "activity")]
pub const POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL: &str =
    include_str!("../migrations/0003_baukit_activity_decisions.sql");

/// Reference migration to copy after [`POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL`]: what the archive
/// of the audit chains holds.
#[cfg(feature = "archive-job")]
pub const POSTGRES_ARCHIVE_MIGRATION_SQL: &str =
    include_str!("../migrations/0004_baukit_audit_archive.sql");

/// Reference migration for a product that archives its activity feeds. Copy it after
/// [`POSTGRES_ARCHIVE_MIGRATION_SQL`] and the data keys of `baukit-credential-vault`.
#[cfg(feature = "archive-job")]
pub const POSTGRES_ACTIVITY_ARCHIVE_MIGRATION_SQL: &str =
    include_str!("../migrations/0005_baukit_activity_archive.sql");

/// Reference migration for a product where an account can ask for its archived activity. Copy it after
/// [`POSTGRES_ACTIVITY_ARCHIVE_MIGRATION_SQL`].
#[cfg(feature = "archive-job")]
pub const POSTGRES_ACTIVITY_REQUESTS_MIGRATION_SQL: &str =
    include_str!("../migrations/0006_baukit_activity_requests.sql");
