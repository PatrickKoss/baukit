use std::num::NonZeroU32;

use baukit_core::maintenance::PURGE_BATCH;
use jiff::Timestamp;

use crate::{
    AuditChain, AuditError, AuditEvent, ChainHead, RetentionBatch, RetentionCursor,
    RetentionOutcome, RetentionPolicy, StoredEntry, SubjectRef, TenantId,
};

/// Rows one retention batch redacts or deletes.
pub(crate) const RETENTION_BATCH: NonZeroU32 = PURGE_BATCH;

/// The audit log port. Every method is scoped to one tenant except [`AuditLog::tenants`].
pub trait AuditLog: Send + Sync {
    /// Appends `event` to the chain of its data class and returns the new entry. An erasure also ends the
    /// consents of the subject with a copy in the consent chain.
    fn append(
        &self,
        tenant: &TenantId,
        event: &AuditEvent,
        occurred_at: Timestamp,
    ) -> impl Future<Output = Result<StoredEntry, AuditError>> + Send;

    /// Entries of `chain` with `seq > after_seq` in `seq` order, at most `limit`.
    fn entries(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
        after_seq: u64,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<StoredEntry>, AuditError>> + Send;

    /// The state of `chain`, or nothing when it never had an entry.
    fn head(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
    ) -> impl Future<Output = Result<Option<ChainHead>, AuditError>> + Send;

    /// Tenants with an entry in any chain, ordered by id, starting after `after`.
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

    /// Does one batch of retention for `limit` rows at most: it redacts expired payloads of one chain, or
    /// deletes rows from the expired start of one chain behind a new anchor. Begin at
    /// [`RetentionCursor::START`] and go on at [`RetentionBatch::next`] with the same `now`. The chains
    /// verify after every batch.
    fn retain_batch(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
        from: RetentionCursor,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<RetentionBatch, AuditError>> + Send;

    /// Runs [`Self::retain_batch`] through every chain of the tenant and returns the totals.
    fn apply_retention(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
    ) -> impl Future<Output = Result<RetentionOutcome, AuditError>> + Send {
        async move {
            let mut total = RetentionOutcome::default();
            let mut next = Some(RetentionCursor::START);
            while let Some(from) = next {
                let batch = self
                    .retain_batch(tenant, policy, now, from, RETENTION_BATCH)
                    .await?;
                total.redacted = total.redacted.saturating_add(batch.outcome.redacted);
                total.deleted = total.deleted.saturating_add(batch.outcome.deleted);
                next = batch.next;
            }
            Ok(total)
        }
    }
}
