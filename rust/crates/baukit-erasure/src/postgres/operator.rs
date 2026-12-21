use crate::lent::warn_of;
use baukit_audit::{AuditAction, TransactionalAuditEvents};
use baukit_core::{
    clock::Clock,
    savepoint::{lend_transaction, take_back_transaction},
};
use baukit_jobs::{NewJob, PostgresJobStore};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::PostgresErasureStore;
use crate::hash::{OPERATOR_KEY_DOMAIN, active_hash};
use crate::metrics::Step;
use crate::store::validate_subject;
use crate::{
    ErasureError, ErasureOutcome, ErasureService, ErasureState, IDENTITY_DELETE_JOB_TYPE,
    IdentityAccountDeleter, IdentityRetention,
};

impl<D, A, C> ErasureService<D, A, PostgresErasureStore<C>>
where
    D: IdentityAccountDeleter,
    A: TransactionalAuditEvents,
    C: Clock,
{
    /// Fences an operator-selected subject inside the caller's transaction.
    ///
    /// The caller erases product rows in this same transaction and commits it.
    /// Retain mode completes immediately. Delete mode queues identity deletion;
    /// register `IdentityDeletionHandler` to process it. No provider call runs here.
    /// Existing fences do not prevent an authorized operator from erasing again.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Configuration`] for an empty subject, [`ErasureError::InvalidSubject`]
    /// for any other subject the kernel rejects, [`ErasureError::HashKeys`] when the hash keys do
    /// not load, [`ErasureError::Database`] or
    /// [`ErasureError::Jobs`] when writing the fence or queueing identity deletion fails, and
    /// [`ErasureError::Receipt`] when the outcome cannot be serialized or decoded.
    #[tracing::instrument(name = "erasure step", skip_all, fields(step = Step::OperatorFence.as_str()), err(level = "debug"))]
    pub async fn fence_as_operator_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        subject: &str,
    ) -> Result<ErasureOutcome, ErasureError> {
        validate_subject(subject)?;
        let store = self.store();
        store.lock_subject(transaction, subject).await?;
        let outcome = ErasureOutcome {
            status: ErasureState::Pending,
            operation_id: Uuid::now_v7(),
            completed_at: None,
        };
        let keys = store.opened_keys(transaction).await?;
        let key_hash = active_hash(
            &keys,
            OPERATOR_KEY_DOMAIN,
            &outcome.operation_id.to_string(),
        )?;
        store
            .insert_operation(transaction, &keys, subject, &key_hash, &outcome)
            .await?;
        let action = AuditAction::SubjectErased {
            account: subject,
            request_id: outcome.operation_id,
            by_subject: false,
        };
        lend_transaction(transaction).await?;
        self.audit_events()
            .record_in(transaction, action, store.clock().now())
            .await?;
        take_back_transaction(transaction)
            .await
            .inspect_err(warn_of("TransactionalAuditEvents::record_in"))?;
        let IdentityRetention::Delete {
            provider_id,
            max_attempts,
            ..
        } = self.identity_retention()
        else {
            return store.complete(transaction, outcome.operation_id).await;
        };
        let payload = serde_json::json!({"subject": subject, "providerId": provider_id, "operationId": outcome.operation_id});
        let job = NewJob::new_at(
            IDENTITY_DELETE_JOB_TYPE,
            payload,
            *max_attempts,
            store.clock().now(),
        )
        .idempotency_key(outcome.operation_id.to_string());
        PostgresJobStore::new(store.pool().clone())
            .enqueue_in_transaction(transaction, job)
            .await?;
        Ok(outcome)
    }
}
