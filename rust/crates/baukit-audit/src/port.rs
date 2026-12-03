use jiff::Timestamp;

use crate::{
    AuditError, AuditEvent, ChainHead, RetentionOutcome, RetentionPolicy, StoredEntry, SubjectRef,
    TenantId,
};

/// The audit log port. Every method is scoped to one tenant except [`AuditLog::tenants`].
pub trait AuditLog: Send + Sync {
    /// Appends `event` to the tenant's chain and returns the new entry.
    fn append(
        &self,
        tenant: &TenantId,
        event: &AuditEvent,
        occurred_at: Timestamp,
    ) -> impl Future<Output = Result<StoredEntry, AuditError>> + Send;

    /// Entries with `seq > after_seq` in `seq` order, at most `limit`.
    fn entries(
        &self,
        tenant: &TenantId,
        after_seq: u64,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<StoredEntry>, AuditError>> + Send;

    fn head(
        &self,
        tenant: &TenantId,
    ) -> impl Future<Output = Result<Option<ChainHead>, AuditError>> + Send;

    /// Tenants ordered by id, starting after `after`.
    fn tenants(
        &self,
        after: Option<&TenantId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<TenantId>, AuditError>> + Send;

    /// The pseudonym for an account id, created on first use.
    fn pseudonym(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> impl Future<Output = Result<SubjectRef, AuditError>> + Send;

    /// Deletes the account id behind a pseudonym. Returns whether one existed.
    fn forget_subject(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> impl Future<Output = Result<bool, AuditError>> + Send;

    /// Redacts expired payloads and deletes the expired prefix of the chain behind a new anchor.
    fn apply_retention(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
    ) -> impl Future<Output = Result<RetentionOutcome, AuditError>> + Send;
}
