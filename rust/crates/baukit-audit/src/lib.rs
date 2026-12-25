//! Tamper-evident, per-tenant hash-chained audit log on PostgreSQL. The README documents the
//! canonical encoding, the database guards and retention.

mod canonical;
mod chain;
mod confidential;
mod emit;
mod error;
mod event;
#[cfg(feature = "maintenance")]
mod job;
#[cfg(feature = "test-support")]
mod memory;
#[cfg(feature = "maintenance")]
mod pass;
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
#[cfg(feature = "maintenance")]
mod verify;

pub use canonical::{
    EntryHeader, GENESIS, Hash, chain_hash, entry_bytes, payload_bytes, payload_digest,
};
pub use chain::{ChainBreak, ChainHead, ChainVerifier, StoredEntry, VerifyError};
pub use confidential::{Confidential, ConfidentialRead};
#[cfg(feature = "postgres")]
pub use emit::TransactionalAuditEvents;
pub use emit::{AuditAction, AuditEvents, NoAuditEvents};
pub use error::AuditError;
pub use event::{
    Actor, AuditEvent, Code, ConsentChange, DataClass, EVENT_VERSION, LoginMethod, Outcome,
    RoleChange, SubjectRef, TenantId, Via,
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
pub use retention::{RetentionOutcome, RetentionPolicy};
#[cfg(feature = "maintenance")]
pub use verify::{
    BROKEN_TENANTS_METRIC, ChainVerification, TenantVerification, VERIFICATIONS_METRIC,
    VerificationSummary, describe_metrics,
};

/// The schema migration: tables, the append-only triggers and the subject pseudonyms.
pub const POSTGRES_MIGRATION_SQL: &str = include_str!("../migrations/0001_baukit_audit.sql");
