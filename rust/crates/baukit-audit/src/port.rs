use std::num::NonZeroU32;

use baukit_core::maintenance::PURGE_BATCH;
use jiff::Timestamp;

use crate::{
    AuditError, AuditEvent, ChainHead, RetentionOutcome, RetentionPolicy, StoredEntry, SubjectRef,
    TenantId,
};

/// Rows one retention batch redacts, and rows it deletes.
pub(crate) const RETENTION_BATCH: NonZeroU32 = PURGE_BATCH;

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

    /// Redacts up to `limit` expired payloads and deletes up to `limit` rows from the expired start
    /// of the chain, behind a new anchor. The chain verifies after every batch.
    fn retain_batch(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<RetentionOutcome, AuditError>> + Send;

    /// Runs [`Self::retain_batch`] until nothing expired is left and returns the totals.
    fn apply_retention(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
    ) -> impl Future<Output = Result<RetentionOutcome, AuditError>> + Send {
        async move {
            let mut total = RetentionOutcome::default();
            loop {
                let batch = self
                    .retain_batch(tenant, policy, now, RETENTION_BATCH)
                    .await?;
                total.redacted = total.redacted.saturating_add(batch.redacted);
                total.deleted = total.deleted.saturating_add(batch.deleted);
                total.anchor_seq = batch.anchor_seq;
                if !batch.more {
                    return Ok(total);
                }
            }
        }
    }
}
