//! The inline identity deletion an erase attempts right after its commit.

use std::time::Duration;

use uuid::Uuid;

use super::{ErasureError, ErasureOutcome, ErasureService};
use crate::kernel::DeletionAnswer;
use crate::metrics::{Outcome, Step, record};
use crate::trace::{Event, Saga, answer_of, observing};
use crate::{IdentityAccountDeleter, IdentityDeletionError};
use baukit_audit::TransactionalAuditEvents;

impl<D: IdentityAccountDeleter, A: TransactionalAuditEvents> ErasureService<D, A> {
    /// Acceptance is already durable. The worker also reconciles a provider success whose
    /// receipt update failed.
    pub(super) async fn attempt_inline(
        &self,
        subject: &str,
        job_id: Uuid,
        outcome: ErasureOutcome,
        deleter: &D,
        inline_timeout: Duration,
    ) -> ErasureOutcome {
        let attempt = self.inline(subject, job_id, outcome.clone(), deleter, inline_timeout);
        attempt.await.unwrap_or_else(|error| {
            tracing::warn!(
                operation_id = %outcome.operation_id,
                error_class = error.class(),
                "inline erasure reconciliation failed",
            );
            outcome
        })
    }
    async fn inline(
        &self,
        subject: &str,
        job_id: Uuid,
        outcome: ErasureOutcome,
        deleter: &D,
        inline_timeout: Duration,
    ) -> Result<ErasureOutcome, ErasureError> {
        let (timed, recorded) = observing(tokio::time::timeout(
            inline_timeout,
            deleter.delete_account(subject),
        ))
        .await;
        // No answer, as after a timeout, changes nothing in the model, like a retryable one.
        let answer = timed
            .as_ref()
            .ok()
            .and_then(|result| answer_of(recorded, result))
            .unwrap_or(DeletionAnswer::Retryable);
        let error_class = match timed {
            Ok(Ok(())) => None,
            Ok(Err(IdentityDeletionError::Retryable)) => Some("retryable"),
            Ok(Err(IdentityDeletionError::Permanent)) => Some("permanent"),
            Ok(Err(IdentityDeletionError::Unavailable { .. })) => Some("unavailable"),
            Err(_) => Some("timeout"),
        };
        if let Some(error_class) = error_class {
            record(Step::IdentityInline, Outcome::Retry);
            tracing::warn!(
                operation_id = %outcome.operation_id,
                error_class,
                "inline identity deletion failed",
            );
            self.release_reservation(subject, job_id, outcome.operation_id, answer)
                .await;
            return Ok(outcome);
        }
        record(Step::IdentityInline, Outcome::Success);
        match self
            .complete_reserved(subject, job_id, &outcome, answer)
            .await
        {
            Ok(completed) => Ok(completed),
            Err(error) => {
                self.release_reservation(subject, job_id, outcome.operation_id, answer)
                    .await;
                Err(error)
            }
        }
    }
    /// Completes the operation only while no worker has claimed its job.
    async fn complete_reserved(
        &self,
        subject: &str,
        job_id: Uuid,
        outcome: &ErasureOutcome,
        answer: DeletionAnswer,
    ) -> Result<ErasureOutcome, ErasureError> {
        let tracer = self.store.trace.tracer();
        let mut transaction = self.store.pool.begin().await?;
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1 FOR UPDATE")
                .bind(job_id)
                .fetch_optional(&mut *transaction)
                .await?;
        if status.as_deref() != Some("pending") {
            transaction.rollback().await?;
            let claimed = Event::inline(answer, None);
            tracer.emit_on(&self.store.pool, subject, claimed).await?;
            return Ok(self
                .store
                .status(subject, outcome.operation_id)
                .await?
                .unwrap_or_else(|| outcome.clone()));
        }
        super::assert_identity_erased(Some(answer), "inline");
        let completed = self
            .store
            .complete(&mut transaction, outcome.operation_id)
            .await?;
        sqlx::query("DELETE FROM job_outbox WHERE id = $1")
            .bind(job_id)
            .execute(&mut *transaction)
            .await?;
        let state = Some(Saga::COMPLETED);
        let line = Event::inline(answer, state);
        tracer.emit(&mut transaction, subject, line).await?;
        transaction.commit().await?;
        Ok(completed)
    }
    /// Makes a reserved job claimable now, so a worker retries without waiting out the reservation.
    /// The trace line comes first, so a worker's claim sorts after it.
    ///
    /// A failure only delays the worker until the reservation ends, so it is logged, not returned.
    async fn release_reservation(
        &self,
        subject: &str,
        job_id: Uuid,
        operation_id: Uuid,
        answer: DeletionAnswer,
    ) {
        let state = Some(Saga::PENDING);
        let line = Event::inline(answer, state);
        let traced = self.store.trace.tracer();
        if traced
            .emit_on(&self.store.pool, subject, line)
            .await
            .is_err()
        {
            tracing::warn!(%operation_id, "inline identity deletion trace line failed");
        }
        let released = sqlx::query(
            "UPDATE job_outbox SET run_after = LEAST(run_after, now()) WHERE id = $1 AND status = 'pending'",
        )
        .bind(job_id)
        .execute(&self.store.pool)
        .await;
        if released.is_err() {
            tracing::warn!(
                %operation_id,
                "inline identity job release failed; a worker claims it after the reservation"
            );
        }
    }
}
