use crate::lent::warn_of;
use baukit_audit::{AuditAction, AuditError, TransactionalAuditEvents};
use baukit_core::{
    clock::Clock,
    savepoint::{BEGIN_LENT, lend_transaction, require_lent_transaction, require_open_transaction},
};
use baukit_jobs::{JobLease, NewJob, PostgresJobStore};
use jiff::Timestamp;
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{PostgresErasureStore, SNAPSHOT_SQL, lock_value};
use crate::hash::{KEY_DOMAIN, SUBJECT_DOMAIN, active_hash, every_hash};
use crate::port::{ErasureAudit, ErasureStore, KeyReceipt, SagaStep};
use crate::{ErasureError, ErasureOutcome};

/// The PostgreSQL unit of work: one `sqlx` transaction.
pub struct PgUnitOfWork {
    transaction: Transaction<'static, Postgres>,
    lent: bool,
}

impl PgUnitOfWork {
    /// Wraps a transaction the caller already began.
    #[must_use]
    pub const fn new(transaction: Transaction<'static, Postgres>) -> Self {
        Self {
            transaction,
            lent: false,
        }
    }

    /// The transaction's connection, for the product's SQL.
    pub fn connection(&mut self) -> &mut PgConnection {
        &mut self.transaction
    }

    /// The transaction, to commit or roll back outside the erasure store.
    #[must_use]
    pub fn into_transaction(self) -> Transaction<'static, Postgres> {
        self.transaction
    }
}

impl<A: TransactionalAuditEvents> ErasureAudit<PgUnitOfWork> for A {
    async fn record_erased(
        &self,
        work: &mut PgUnitOfWork,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> Result<(), AuditError> {
        self.record_in(work.connection(), action, at).await
    }
}

impl<C: Clock> PostgresErasureStore<C> {
    async fn find_receipt(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        let keys = self.opened_keys(connection).await?;
        let previous: Option<(Vec<u8>, Value)> = sqlx::query_as(
            "SELECT subject_hash, response FROM erasure_operations WHERE key_hash = ANY($1)",
        )
        .bind(every_hash(&keys, KEY_DOMAIN, key))
        .fetch_optional(connection)
        .await?;
        let subject_hashes = every_hash(&keys, SUBJECT_DOMAIN, subject);
        Ok(previous.map(|(owner, response)| KeyReceipt {
            same_subject: subject_hashes.contains(&owner),
            response,
        }))
    }
}

impl<C: Clock> ErasureStore for PostgresErasureStore<C> {
    type UnitOfWork = PgUnitOfWork;
    type Clock = C;

    fn clock(&self) -> &C {
        &self.clock
    }

    async fn begin(&self) -> Result<PgUnitOfWork, ErasureError> {
        Ok(PgUnitOfWork {
            transaction: self.pool.begin_with(BEGIN_LENT).await?,
            lent: true,
        })
    }

    async fn commit(&self, work: PgUnitOfWork) -> Result<(), ErasureError> {
        Ok(work.transaction.commit().await?)
    }

    async fn require_open(
        &self,
        work: &mut PgUnitOfWork,
        hook: &'static str,
    ) -> Result<(), ErasureError> {
        if work.lent {
            return Ok(require_lent_transaction(work.connection())
                .await
                .inspect_err(warn_of(hook))?);
        }
        require_open_transaction(work.connection())
            .await
            .inspect_err(warn_of(hook))?;
        lend_transaction(work.connection()).await?;
        work.lent = true;
        Ok(())
    }

    async fn lock_key(&self, work: &mut PgUnitOfWork, key: &str) -> Result<(), ErasureError> {
        lock_value(work.connection(), KEY_DOMAIN, key).await
    }

    async fn receipt_for_key(
        &self,
        work: &mut PgUnitOfWork,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        self.find_receipt(work.connection(), subject, key).await
    }

    async fn peek_receipt_for_key(
        &self,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        let mut snapshot = self.pool.begin_with(SNAPSHOT_SQL).await?;
        let receipt = self.find_receipt(&mut snapshot, subject, key).await?;
        snapshot.commit().await?;
        Ok(receipt)
    }

    async fn lock_subjects(
        &self,
        work: &mut PgUnitOfWork,
        subjects: &[&str],
    ) -> Result<(), ErasureError> {
        Self::lock_subjects(self, work.connection(), subjects).await
    }

    async fn fence_subject(
        &self,
        work: &mut PgUnitOfWork,
        subject: &str,
    ) -> Result<(), ErasureError> {
        Self::fence_subject(self, work.connection(), subject).await
    }

    async fn guard(
        &self,
        work: &mut PgUnitOfWork,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        Self::guard(self, work.connection(), subject, authenticated_at).await
    }

    async fn is_fenced(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<bool, ErasureError> {
        Self::is_fenced(self, subject, authenticated_at).await
    }

    async fn record_operation(
        &self,
        work: &mut PgUnitOfWork,
        subject: &str,
        key: &str,
        outcome: &ErasureOutcome,
    ) -> Result<(), ErasureError> {
        let connection = work.connection();
        let keys = self.opened_keys(connection).await?;
        let key_hash = active_hash(&keys, KEY_DOMAIN, key)?;
        self.insert_operation(connection, &keys, subject, &key_hash, outcome)
            .await
    }

    async fn complete(
        &self,
        work: &mut PgUnitOfWork,
        operation_id: Uuid,
    ) -> Result<ErasureOutcome, ErasureError> {
        Self::complete(self, work.connection(), operation_id).await
    }

    async fn status(
        &self,
        subject: &str,
        operation_id: Uuid,
    ) -> Result<Option<ErasureOutcome>, ErasureError> {
        Self::status(self, subject, operation_id).await
    }

    async fn enqueue_job(
        &self,
        work: &mut PgUnitOfWork,
        job: NewJob,
    ) -> Result<Uuid, ErasureError> {
        let outcome = PostgresJobStore::new(self.pool.clone())
            .enqueue_in_transaction(&mut work.transaction, job)
            .await?;
        Ok(outcome.job.id)
    }

    async fn lock_pending_job(
        &self,
        work: &mut PgUnitOfWork,
        job_id: Uuid,
    ) -> Result<bool, ErasureError> {
        let status = self.lock_job_status(work.connection(), job_id).await?;
        Ok(status.as_deref() == Some("pending"))
    }

    async fn delete_job(&self, work: &mut PgUnitOfWork, job_id: Uuid) -> Result<(), ErasureError> {
        Ok(Self::delete_job(self, work.connection(), job_id).await?)
    }

    async fn release_job(&self, job_id: Uuid) -> Result<(), ErasureError> {
        Ok(Self::release_job(self, job_id).await?)
    }

    async fn complete_lease(
        &self,
        work: &mut PgUnitOfWork,
        lease: &JobLease,
    ) -> Result<bool, ErasureError> {
        Ok(PostgresJobStore::new(self.pool.clone())
            .complete_lease_despite_cancellation_in_transaction(
                &mut work.transaction,
                lease,
                self.clock.now(),
            )
            .await?)
    }

    async fn prepare_trace(&self) -> Result<(), ErasureError> {
        self.trace.tracer().prepare(&self.pool).await
    }

    async fn emit(
        &self,
        work: &mut PgUnitOfWork,
        subject: &str,
        step: SagaStep,
    ) -> Result<(), ErasureError> {
        self.trace
            .tracer()
            .emit(work.connection(), subject, step.0)
            .await
    }

    async fn emit_now(&self, subject: &str, step: SagaStep) -> Result<(), ErasureError> {
        self.trace
            .tracer()
            .emit_on(&self.pool, subject, step.0)
            .await
    }
}
