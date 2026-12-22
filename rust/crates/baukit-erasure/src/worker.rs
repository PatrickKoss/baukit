use crate::kernel::DeletionAnswer;
use crate::metrics::{Step, record_job};
use crate::port::{ErasureStore, SagaStep};
use crate::trace::{Event, Saga, answer_of, observing};
use crate::{
    IDENTITY_DELETE_JOB_TYPE, IdentityAccountDeleter, IdentityDeletionError, PostgresErasureStore,
};
use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler};

use serde::Deserialize;
use uuid::{Uuid, fmt::Hyphenated};

/// A validated identity deletion job payload.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Payload {
    /// Provider subject to delete.
    pub subject: String,
    /// Provider the producer selected.
    pub provider_id: String,
    /// Erasure operation to complete.
    pub operation_id: Uuid,
}

/// Decodes a job payload for `provider_id`. Only a well-formed subject is returned.
///
/// # Errors
///
/// A permanent [`JobError`] for a malformed payload, another provider, or a subject that is
/// not exactly one well-formed provider path segment.
pub fn parse_payload(value: &serde_json::Value, provider_id: &str) -> Result<Payload, JobError> {
    let payload: Payload = serde_json::from_value(value.clone())
        .map_err(|_| JobError::permanent("invalid identity deletion payload"))?;
    if payload.provider_id != provider_id {
        return Err(JobError::permanent("identity deletion provider mismatch"));
    }
    if !crate::kernel::is_well_formed_subject(&payload.subject) {
        return Err(JobError::permanent("invalid identity deletion payload"));
    }
    Ok(payload)
}

/// Lease-aware identity deletion handler. WorkerRunner supplies retry backoff.
///
/// `S` is the [`ErasureStore`] the erasure service wrote the operation to.
#[derive(Clone)]
pub struct IdentityDeletionHandler<D, S = PostgresErasureStore> {
    store: S,
    provider_id: String,
    deleter: D,
}
impl<D: IdentityAccountDeleter, S: ErasureStore> IdentityDeletionHandler<D, S> {
    /// Registers the provider used by the producer. The handler reads time from the store's clock.
    pub const fn new(store: S, provider_id: String, deleter: D) -> Self {
        Self {
            store,
            provider_id,
            deleter,
        }
    }
}
impl<D: IdentityAccountDeleter, S: ErasureStore> IdentityDeletionHandler<D, S> {
    /// Refuses a payload the worker will never run.
    async fn reject_payload(&self, job: &ClaimedJob, error: JobError) -> JobError {
        let Some(operation_id) = recoverable_operation_id(&job.payload) else {
            tracing::error!(job_id = %job.id, "identity deletion payload has no operation id");
            return error;
        };
        self.fail_for_good(
            job,
            operation_id,
            error,
            "identity deletion payload rejected",
            None,
        )
        .await
    }

    /// Reports a failure after which no attempt follows. The store fails the operation in the
    /// transaction that fails the job, so a worker that dies before that leaves both to the
    /// next attempt.
    async fn fail_for_good(
        &self,
        job: &ClaimedJob,
        operation_id: Uuid,
        error: JobError,
        reason: &'static str,
        attempt: Option<(&str, Option<DeletionAnswer>)>,
    ) -> JobError {
        if let Some((subject, answer)) = attempt
            && let Err(trace) = self
                .trace_attempt(None, subject, job, answer, Saga::FAILED)
                .await
        {
            return trace;
        }
        tracing::error!(
            job_id = %job.id,
            operation_id = %operation_id,
            reason,
            "identity deletion failed for good, the operation fails with its job",
        );
        error
    }
}

impl<D, S: ErasureStore> IdentityDeletionHandler<D, S> {
    /// `Claim` and `WorkerDelete` for an attempt whose request reached the provider, in
    /// `work` when the attempt's outcome commits there. The claim is logged with the answer,
    /// because a deferral up to `WorkerConfig::max_deferrals` consumes no attempt and the model
    /// has no step for it.
    async fn trace_attempt(
        &self,
        work: Option<&mut S::UnitOfWork>,
        subject: &str,
        job: &ClaimedJob,
        answer: Option<DeletionAnswer>,
        state: Saga,
    ) -> Result<(), JobError> {
        let Some(answer) = answer else {
            return Ok(());
        };
        let claim = SagaStep(Event::claim(job.attempts));
        let delete = SagaStep(Event::worker_delete(answer, state));
        let emitted = match work {
            Some(work) => match self.store.emit(work, subject, claim).await {
                Ok(()) => self.store.emit(work, subject, delete).await,
                Err(error) => Err(error),
            },
            None => match self.store.emit_now(subject, claim).await {
                Ok(()) => self.store.emit_now(subject, delete).await,
                Err(error) => Err(error),
            },
        };
        emitted.map_err(|_| JobError::retryable("erasure trace line unavailable"))
    }
}

/// The operation id in the hyphenated form the producer writes, the only one the
/// `erasure_job_failed` trigger reads.
pub(crate) fn recoverable_operation_id(value: &serde_json::Value) -> Option<Uuid> {
    let id: Hyphenated = value.get("operationId")?.as_str()?.parse().ok()?;
    Some(id.into_uuid())
}

impl<D: IdentityAccountDeleter, S: ErasureStore> JobHandler for IdentityDeletionHandler<D, S> {
    fn job_types(&self) -> &'static [&'static str] {
        &[IDENTITY_DELETE_JOB_TYPE]
    }
    fn finishes_despite_cancellation(&self, _job_type: &str) -> bool {
        true
    }
    #[tracing::instrument(name = "erasure step", skip_all, fields(step = Step::IdentityJob.as_str()), err(level = "debug"))]
    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        record_job(self.delete_identity(job, cancellation).await)
    }
}

impl<D: IdentityAccountDeleter, S: ErasureStore> IdentityDeletionHandler<D, S> {
    async fn delete_identity(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        if job.job_type != IDENTITY_DELETE_JOB_TYPE {
            return Err(JobError::permanent("identity deletion provider mismatch"));
        }
        let payload = match parse_payload(&job.payload, &self.provider_id) {
            Ok(payload) => payload,
            Err(error) => return Err(self.reject_payload(job, error).await),
        };
        self.store
            .prepare_trace()
            .await
            .map_err(|_| JobError::retryable("erasure trace table unavailable"))?;
        let (result, recorded) = observing(self.deleter.delete_account(&payload.subject)).await;
        let answer = answer_of(recorded, &result);
        let attempt = Some((payload.subject.as_str(), answer));
        match result {
            Ok(()) => {}
            Err(IdentityDeletionError::Retryable) => {
                let error = JobError::retryable("identity deletion temporarily unavailable");
                if job.attempts < job.max_attempts {
                    let requeued = Saga::PENDING;
                    self.trace_attempt(None, &payload.subject, job, answer, requeued)
                        .await?;
                    return Err(error);
                }
                return Err(self
                    .fail_for_good(
                        job,
                        payload.operation_id,
                        error,
                        "identity deletion attempts exhausted",
                        attempt,
                    )
                    .await);
            }
            Err(IdentityDeletionError::Unavailable { retry_after }) => {
                return Err(JobError::deferred(
                    "identity provider unavailable",
                    retry_after,
                ));
            }
            Err(IdentityDeletionError::Permanent) => {
                return Err(self
                    .fail_for_good(
                        job,
                        payload.operation_id,
                        JobError::permanent("identity deletion rejected permanently"),
                        "identity deletion rejected permanently",
                        attempt,
                    )
                    .await);
            }
        }
        self.complete_identity(job, &cancellation, &payload, answer)
            .await?;
        cancellation.mark_completed_in_transaction();
        Ok(())
    }
    async fn complete_identity(
        &self,
        job: &ClaimedJob,
        cancellation: &JobCancellation,
        payload: &Payload,
        answer: Option<DeletionAnswer>,
    ) -> Result<(), JobError> {
        let mut work = self
            .store
            .begin()
            .await
            .map_err(|_| JobError::retryable("erasure completion database unavailable"))?;
        let owned = self
            .store
            .complete_lease(&mut work, cancellation.lease())
            .await
            .map_err(|_| JobError::retryable("erasure completion job store unavailable"))?;
        if !owned {
            return Err(JobError::retryable("erasure completion lease lost"));
        }
        crate::store::assert_identity_erased(answer, "worker");
        self.store
            .complete(&mut work, payload.operation_id)
            .await
            .map_err(|error| match error {
                crate::ErasureError::OperationFailed => {
                    JobError::permanent("erasure operation already failed")
                }
                _ => JobError::retryable("erasure completion receipt unavailable"),
            })?;
        self.store
            .delete_job(&mut work, job.id)
            .await
            .map_err(|_| JobError::retryable("erasure completed job cleanup unavailable"))?;
        let completed = Saga::COMPLETED;
        self.trace_attempt(Some(&mut work), &payload.subject, job, answer, completed)
            .await?;
        self.store
            .commit(work)
            .await
            .map_err(|_| JobError::retryable("erasure completion commit unavailable"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_id_survives_an_invalid_subject_but_not_a_malformed_id() {
        let id = Uuid::now_v7();
        let payload = serde_json::json!({"subject": "a\nb", "providerId": "p", "operationId": id});
        assert!(parse_payload(&payload, "p").is_err());
        assert_eq!(recoverable_operation_id(&payload), Some(id));
        for unreadable in [
            serde_json::json!({"subject": "a"}),
            serde_json::json!({"operationId": "not-a-uuid"}),
            serde_json::json!({"operationId": id.simple().to_string()}),
            serde_json::json!("garbage"),
        ] {
            assert_eq!(recoverable_operation_id(&unreadable), None);
        }
    }
}
