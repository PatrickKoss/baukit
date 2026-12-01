//! Tamper-evident, per-tenant hash-chained audit log on PostgreSQL. The README documents the
//! canonical encoding, the database guards and retention.

mod canonical;
mod chain;
mod error;
mod event;
mod job;
mod port;
mod postgres;
mod retention;
mod verify;

pub use canonical::{
    EntryHeader, GENESIS, Hash, chain_hash, entry_bytes, payload_bytes, payload_digest,
};
pub use chain::{ChainBreak, ChainHead, ChainVerifier, StoredEntry, VerifyError};
pub use error::AuditError;
pub use event::{
    Actor, AuditEvent, Code, DataClass, EVENT_VERSION, LoginMethod, Outcome, RoleChange,
    SubjectRef, TenantId,
};
pub use job::{AuditMaintenanceJob, MAINTENANCE_JOB_TYPE};
pub use port::AuditLog;
pub use postgres::{PostgresAuditLog, append_in_transaction};
pub use retention::{RetentionOutcome, RetentionPolicy};
pub use verify::{
    BROKEN_TENANTS_METRIC, ChainVerification, TenantVerification, VERIFICATIONS_METRIC,
    VerificationSummary, describe_metrics,
};

/// The schema migration: tables, the append-only triggers and the subject pseudonyms.
pub const POSTGRES_MIGRATION_SQL: &str = include_str!("../migrations/0001_baukit_audit.sql");
