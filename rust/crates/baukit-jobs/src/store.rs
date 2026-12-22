use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use std::{future::Future, num::NonZeroU32, time::Duration};

use baukit_core::clock::{Clock as _, SystemClock};
use jiff::Timestamp;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Row as _, Transaction};
use tracing::Instrument as _;
use uuid::Uuid;

use crate::{
    CancellationOutcome, ClaimedJob, EnqueueOutcome, FailureDisposition, Job, JobLease, JobStatus,
    NewJob, QueueDepth, ReleaseReason, StoreError, TerminalJobCleanupOutcome, TerminalJobCutoffs,
};

mod claim;
mod enqueue;
mod lease;
mod listener;
mod maintenance;
#[cfg(feature = "test-support")]
mod memory;
mod queue;
mod requeue;
mod trace;
mod validation;

use claim::{ClaimRequest, claim_on};
use enqueue::{enqueue_deduplicated_on, enqueue_on};
pub use listener::{JOB_ENQUEUED_CHANNEL, spawn_enqueue_listener};
pub use maintenance::FINISHED_JOB_RETENTION;
#[cfg(feature = "test-support")]
pub use memory::MemoryJobStore;
pub use requeue::MAX_REQUEUE_BATCH_SIZE;
use requeue::{requeue_failed_on, validate_requeue};
pub use trace::JobTrace;
#[cfg(feature = "trace-validation")]
pub use trace::database_trace_lines;
use trace::{LeaseWrite, Tracer, lease_state_columns};

/// The claim's candidate query, exposed so tests can `EXPLAIN` it.
#[doc(hidden)]
pub const CLAIM_CANDIDATE_SQL: &str = claim::CANDIDATE_SQL;
use lease::{
    LeaseKey, attempt_param, check_lease_on, finish_on, heartbeat_on, lease_deadline, release_on,
};
use queue::{oldest_ready_age_on, queue_depth_on};

use validation::{
    bound_error, parse_failure_reason, parse_status, validate_deduplicated_job, validate_job_types,
    validate_new_job, validate_text, validate_worker_id,
};

const MAX_JOB_TYPE_LENGTH: usize = 200;
const MAX_WORKER_ID_LENGTH: usize = 300;
const MAX_IDEMPOTENCY_KEY_LENGTH: usize = 500;
const MAX_DEDUPE_KEY_LENGTH: usize = 500;
const MAX_CONCURRENCY_KEY_LENGTH: usize = 500;
const MAX_ERROR_LENGTH: usize = 10_000;

#[derive(Clone, Copy)]
enum Deduplication {
    Active,
    Pending,
}

macro_rules! cancellation_assignments {
    () => {
        "status = CASE WHEN status = 'pending' THEN 'cancelled' ELSE status END, locked_by = CASE WHEN status = 'pending' THEN NULL ELSE locked_by END, locked_until = CASE WHEN status = 'pending' THEN NULL ELSE locked_until END, cancel_requested_at = CASE WHEN status = 'running' THEN $1 ELSE NULL END, updated_at = GREATEST($1, created_at)"
    };
}

/// Largest terminal-job cleanup batch accepted by [`PostgresJobStore`].
pub const MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE: u32 = 10_000;

/// Durable job lifecycle operations used by the worker runner.
///
/// Implementations must make claim and finish transitions conditional on lease
/// ownership. The PostgreSQL adapter uses `FOR UPDATE SKIP LOCKED` and performs
/// attempt increment in the same transaction as claim.
pub trait JobStore: Send + Sync + 'static {
    /// Enqueues a job, returning the existing row for a duplicate idempotency key.
    fn enqueue(
        &self,
        job: NewJob,
    ) -> impl Future<Output = Result<EnqueueOutcome, StoreError>> + Send;

    /// Claims the oldest ready job whose type is in `job_types` and increments
    /// its attempt count atomically.
    ///
    /// Rows of other types stay untouched, so a type that no worker handles
    /// remains pending. An empty `job_types` set is invalid input because it
    /// can never claim a job. Concurrency keys are not limited; see
    /// [`Self::claim_with_key_limit`].
    fn claim<'a>(
        &'a self,
        worker_id: &'a str,
        job_types: &'a [&'a str],
        now: Timestamp,
        lease_for: Duration,
    ) -> impl Future<Output = Result<Option<ClaimedJob>, StoreError>> + Send {
        self.claim_with_key_limit(worker_id, job_types, now, lease_for, None)
    }

    /// Claims like [`Self::claim`], skipping ready rows whose
    /// [`NewJob::concurrency_key`] already has `max_per_key` running jobs with
    /// a live lease. `None` claims regardless of keys.
    fn claim_with_key_limit<'a>(
        &'a self,
        worker_id: &'a str,
        job_types: &'a [&'a str],
        now: Timestamp,
        lease_for: Duration,
        max_per_key: Option<NonZeroU32>,
    ) -> impl Future<Output = Result<Option<ClaimedJob>, StoreError>> + Send;

    /// Completes the job while `lease` still owns it.
    fn complete<'a>(
        &'a self,
        lease: &'a JobLease,
        now: Timestamp,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Records a failed attempt, retrying only when permitted and attempts remain.
    ///
    /// Returns `None` when `lease` no longer owns the job, and when `retryable` is set while a
    /// cancellation is requested: such a job must not run again, so the caller ends it with
    /// [`Self::cancel`]. A permanent failure is recorded despite the request.
    fn record_failure<'a>(
        &'a self,
        lease: &'a JobLease,
        retryable: bool,
        retry_at: Timestamp,
        error: &'a str,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<FailureDisposition>, StoreError>> + Send;

    /// Returns whether cancellation was requested for a running job.
    fn cancellation_requested(
        &self,
        job_id: Uuid,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Requests cancellation, immediately cancelling pending jobs.
    fn request_cancellation(
        &self,
        job_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Marks the job cancelled while `lease` still owns it.
    fn cancel<'a>(
        &'a self,
        lease: &'a JobLease,
        now: Timestamp,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Extends the lease of a job this worker still owns to `now + lease_for`.
    ///
    /// Returns false when the job is no longer running under this worker's
    /// unexpired lease.
    fn heartbeat<'a>(
        &'a self,
        lease: &'a JobLease,
        lease_for: Duration,
        now: Timestamp,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// Returns an owned running job to pending at `run_after`.
    ///
    /// `reason` decides whether the attempt is given back and whether
    /// `deferrals` grows; see [`ReleaseReason`]. A job with
    /// a cancellation request is not released. Returns `None` when this worker
    /// no longer owns the job.
    fn release<'a>(
        &'a self,
        lease: &'a JobLease,
        run_after: Timestamp,
        reason: ReleaseReason,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<FailureDisposition>, StoreError>> + Send;

    /// Returns how long the oldest claimable pending job of `job_types` has
    /// been ready, or zero when none is ready.
    ///
    /// Rows scheduled after `now` do not count.
    fn oldest_pending_age<'a>(
        &'a self,
        job_types: &'a [&'a str],
        now: Timestamp,
    ) -> impl Future<Output = Result<Duration, StoreError>> + Send;

    /// Counts pending, running and failed rows of `job_types`.
    fn queue_depth<'a>(
        &'a self,
        job_types: &'a [&'a str],
    ) -> impl Future<Output = Result<QueueDepth, StoreError>> + Send;

    /// Probes the same locking query shape used to claim work without claiming it.
    fn ready(&self) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// PostgreSQL [`JobStore`] backed by a product-owned `job_outbox` table.
#[derive(Clone, Debug)]
pub struct PostgresJobStore {
    pool: PgPool,
    retained_kinds: Vec<String>,
    retained_failed_kinds: Vec<String>,
    tracer: Tracer,
}

impl PostgresJobStore {
    /// Creates a store using an existing product pool.
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            retained_kinds: Vec::new(),
            retained_failed_kinds: Vec::new(),
            tracer: Tracer::none(),
        }
    }

    /// Records a `JobLease` trace event for every claim, sweep, owned-lease
    /// write and cancellation request this store commits, in the same
    /// transaction. See `models/JobLease/README.md`.
    #[cfg(feature = "trace-validation")]
    #[must_use]
    pub fn with_trace_sink(mut self, sink: baukit_trace::SelectedTraceSink) -> Self {
        self.tracer = Tracer::shared(sink);
        self
    }

    /// Emits to the process's [`JobTrace`]. Every store of one process should
    /// share one, so they write one file. Without the `trace-validation`
    /// feature this changes nothing.
    #[must_use]
    pub fn with_trace(mut self, trace: &JobTrace) -> Self {
        self.tracer = trace.tracer();
        self
    }

    /// The sink set by [`Self::with_trace_sink`]. Call its `finish` at the end
    /// of a traced test.
    #[cfg(feature = "trace-validation")]
    pub fn trace_sink(&self) -> Option<&baukit_trace::SelectedTraceSink> {
        self.tracer.sink()
    }

    /// Retains jobs of these kinds in every terminal status for separate cleanup.
    #[must_use]
    pub fn retain_kinds(mut self, kinds: &[&str]) -> Self {
        self.retained_kinds = kinds.iter().map(|kind| (*kind).to_owned()).collect();
        self
    }

    /// Retains failed jobs of these kinds for inspection and repair.
    ///
    /// Successful and cancelled jobs of these kinds still follow their cutoffs
    /// unless also retained by [`Self::retain_kinds`].
    #[must_use]
    pub fn retain_failed_kinds(mut self, kinds: &[&str]) -> Self {
        self.retained_failed_kinds = kinds.iter().map(|kind| (*kind).to_owned()).collect();
        self
    }

    /// Returns the underlying pool for product-level transaction composition.
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Enqueues inside a caller-owned transaction.
    ///
    /// Use this with a domain mutation to implement the transactional outbox
    /// pattern. The transaction remains owned by the caller.
    ///
    /// A traced store inserts the `Enqueue` event into this transaction, so it
    /// commits or rolls back with the row. Its `seq` still sorts below every
    /// claim, because no worker can claim the row before the commit and a claim
    /// takes its `seq` after that.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when the job fails validation or `max_attempts` exceeds
    /// `i32::MAX`, [`StoreError::Database`] when the insert fails, and
    /// [`StoreError::InvalidData`] when the stored row does not decode.
    pub async fn enqueue_in_transaction(
        &self,
        transaction: &mut PgConnection,
        job: NewJob,
    ) -> Result<EnqueueOutcome, StoreError> {
        validate_new_job(&job)?;
        self.tracer.prepare(&self.pool).await?;
        let job = self.tracer.stamp_clock(job).await;
        let (outcome, seq) = enqueue_on(transaction, job).await?;
        if let Some(seq) = seq {
            self.tracer.enqueue(transaction, &outcome.job, seq).await?;
        }
        Ok(crate::capture::snapshot(outcome))
    }

    /// Enqueues or returns the pending or running job with the same type and key.
    ///
    /// Succeeded, failed, and cancelled jobs allow a new row. A duplicate keeps
    /// the original payload, schedule, and attempt budget. `dedupe_key` must
    /// contain 1 to 500 characters and cannot be blank. The job must not have
    /// an idempotency key. Apply migration 0004 before using this method.
    ///
    /// The store commits its transaction even if the caller is cancelled.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when the job or `dedupe_key` fails validation or
    /// `max_attempts` exceeds `i32::MAX`, [`StoreError::Database`] when the transaction fails,
    /// [`StoreError::InvalidData`] when the stored row does not decode, and
    /// [`StoreError::Task`] when the owned store task panics or is aborted.
    pub async fn enqueue_deduplicated(
        &self,
        job: NewJob,
        dedupe_key: &str,
    ) -> Result<EnqueueOutcome, StoreError> {
        self.enqueue_with_deduplication(job, dedupe_key, Deduplication::Active)
            .await
    }

    /// Enqueues or returns the pending job with the same type and key.
    ///
    /// Running jobs allow one pending follow-up. Claiming clears the pending
    /// key, so retries of an already claimed job do not occupy it. This mode
    /// uses a separate key column from [`Self::enqueue_deduplicated`]; the same
    /// type and key in different modes do not deduplicate each other.
    /// Key validation and transaction ownership follow that method's rules.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when the job or `dedupe_key` fails validation or
    /// `max_attempts` exceeds `i32::MAX`, [`StoreError::Database`] when the transaction fails,
    /// [`StoreError::InvalidData`] when the stored row does not decode, and
    /// [`StoreError::Task`] when the owned store task panics or is aborted.
    pub async fn enqueue_pending_deduplicated(
        &self,
        job: NewJob,
        dedupe_key: &str,
    ) -> Result<EnqueueOutcome, StoreError> {
        self.enqueue_with_deduplication(job, dedupe_key, Deduplication::Pending)
            .await
    }

    async fn enqueue_with_deduplication(
        &self,
        job: NewJob,
        dedupe_key: &str,
        deduplication: Deduplication,
    ) -> Result<EnqueueOutcome, StoreError> {
        validate_deduplicated_job(&job, dedupe_key)?;
        let pool = self.pool.clone();
        let dedupe_key = dedupe_key.to_owned();
        owned_operation(async move {
            let mut transaction = pool.begin().await.map_err(StoreError::database)?;
            let outcome =
                enqueue_deduplicated_on(&mut transaction, job, &dedupe_key, deduplication).await?;
            transaction.commit().await.map_err(StoreError::database)?;
            Ok(outcome)
        })
        .await
        .map(crate::capture::snapshot)
    }

    /// Enqueues with active-job deduplication in a caller-owned transaction.
    ///
    /// Uses the same rules as [`Self::enqueue_deduplicated`]. A returned
    /// existing row stays locked until the caller commits or rolls back, so
    /// keep the transaction short. The caller owns transaction completion.
    /// At repeatable read or serializable isolation, retry the whole transaction
    /// if PostgreSQL reports a serialization failure.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when the job or `dedupe_key` fails validation or
    /// `max_attempts` exceeds `i32::MAX`, [`StoreError::Database`] when a statement fails,
    /// including serialization failures, and [`StoreError::InvalidData`] when the stored row
    /// does not decode.
    pub async fn enqueue_deduplicated_in_transaction(
        &self,
        transaction: &mut PgConnection,
        job: NewJob,
        dedupe_key: &str,
    ) -> Result<EnqueueOutcome, StoreError> {
        validate_deduplicated_job(&job, dedupe_key)?;
        enqueue_deduplicated_on(transaction, job, dedupe_key, Deduplication::Active).await
    }

    /// Enqueues with pending-only deduplication in a caller-owned transaction.
    ///
    /// Uses [`Self::enqueue_pending_deduplicated`] rules and holds an existing
    /// pending row locked until commit or rollback. Keep the transaction short.
    /// At repeatable read or serializable isolation, retry the whole transaction
    /// if PostgreSQL reports a serialization failure.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when the job or `dedupe_key` fails validation or
    /// `max_attempts` exceeds `i32::MAX`, [`StoreError::Database`] when a statement fails,
    /// including serialization failures, and [`StoreError::InvalidData`] when the stored row
    /// does not decode.
    pub async fn enqueue_pending_deduplicated_in_transaction(
        &self,
        transaction: &mut PgConnection,
        job: NewJob,
        dedupe_key: &str,
    ) -> Result<EnqueueOutcome, StoreError> {
        validate_deduplicated_job(&job, dedupe_key)?;
        enqueue_deduplicated_on(transaction, job, dedupe_key, Deduplication::Pending).await
    }

    /// Marks the job successful inside a caller-owned transaction while `lease` owns it.
    ///
    /// Product writes made earlier in the transaction commit or roll back with
    /// it. A stale attempt of the same worker never matches after a sibling
    /// slot reclaimed the job.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid worker id or attempt and
    /// [`StoreError::Database`] when the update fails.
    pub async fn complete_lease_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        self.tracer.prepare(&self.pool).await?;
        let row = finish_on(
            transaction,
            LeaseKey::attempt(lease)?,
            JobStatus::Succeeded,
            false,
            now,
        )
        .await?;
        self.tracer
            .lease_write(transaction, LeaseWrite::Complete, lease, row.as_ref())
            .await?;
        Ok(row.is_some())
    }

    /// Checks that `lease` still owns the job, without locking the row.
    ///
    /// Returns true only for a running job held by the lease's worker and
    /// attempt, with a lease strictly later than `now` and no cancellation
    /// request. The answer can be out of date right after the call: renewal,
    /// cancellation and another worker's claim go on while the transaction is
    /// open. Write the result in the transaction that calls
    /// [`Self::complete_lease_in_transaction`], and roll back when it returns
    /// false.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid worker id or attempt and
    /// [`StoreError::Database`] when the query fails.
    pub async fn check_lease_held_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        check_lease_on(transaction, LeaseKey::attempt(lease)?, now).await
    }

    /// Cancels jobs with an exact idempotency key inside the caller's transaction.
    ///
    /// Only `job_type` matches are changed. Pending jobs become cancelled with
    /// locks cleared. Running jobs retain their lease and receive a cancellation
    /// request for the runner to finish. Terminal jobs stay untouched.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for a blank or overlong `job_type` or `key`,
    /// [`StoreError::Database`] when the update fails, and [`StoreError::InvalidData`] for an
    /// unknown returned status.
    pub async fn request_cancellation_by_key_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        job_type: &str,
        key: &str,
        now: Timestamp,
    ) -> Result<CancellationOutcome, StoreError> {
        validate_text("job_type", job_type, MAX_JOB_TYPE_LENGTH)?;
        validate_text("idempotency_key", key, MAX_IDEMPOTENCY_KEY_LENGTH)?;
        request_cancellation_by_key_on(transaction, job_type, key, now).await
    }

    /// Cancels jobs with a literal key prefix inside the caller's transaction.
    ///
    /// The prefix must contain 1 to 500 characters and cannot be blank. `%` and
    /// `_` match literally. Only jobs of `job_type` are changed, using the same
    /// lifecycle as [`Self::request_cancellation_by_key_in_transaction`].
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for a blank or overlong `job_type` or `prefix`,
    /// [`StoreError::Database`] when the update fails, and [`StoreError::InvalidData`] for an
    /// unknown returned status.
    pub async fn request_cancellation_by_key_prefix_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        job_type: &str,
        prefix: &str,
        now: Timestamp,
    ) -> Result<CancellationOutcome, StoreError> {
        validate_text("job_type", job_type, MAX_JOB_TYPE_LENGTH)?;
        validate_text("idempotency_key_prefix", prefix, MAX_IDEMPOTENCY_KEY_LENGTH)?;
        request_cancellation_by_key_prefix_on(transaction, job_type, prefix, now).await
    }

    /// Returns failed jobs of `job_type` among `ids` to pending, ready now.
    ///
    /// Requeued rows restart with zero attempts and deferrals and no failure
    /// reason or last error. Ids of other types or statuses are ignored. A
    /// failed row whose active dedupe key a pending or running row holds stays
    /// failed, and of several failed rows sharing one key only the newest is
    /// requeued. Returns the requeued ids and notifies
    /// [`JOB_ENQUEUED_CHANNEL`] when there is at least one.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid `job_type` or when `ids` is
    /// empty or longer than [`MAX_REQUEUE_BATCH_SIZE`], and
    /// [`StoreError::Database`] when the transaction fails.
    pub async fn requeue_failed(
        &self,
        job_type: &str,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, StoreError> {
        self.requeue_failed_at(job_type, ids, SystemClock.now())
            .await
    }

    /// Like [`Self::requeue_failed`], with the jobs ready to run from `now`.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::requeue_failed`].
    pub async fn requeue_failed_at(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        validate_requeue(job_type, ids)?;
        let mut transaction = self.pool.begin().await.map_err(StoreError::database)?;
        let requeued = requeue_failed_on(&mut transaction, job_type, ids, now).await?;
        transaction.commit().await.map_err(StoreError::database)?;
        Ok(requeued)
    }

    /// Deletes at most one batch of terminal jobs.
    ///
    /// A row is eligible when its status is `succeeded`, `cancelled`, or
    /// `failed` and its `updated_at` is earlier than that status's cutoff.
    /// Kinds configured with [`Self::retain_kinds`] are never eligible. Kinds
    /// configured with [`Self::retain_failed_kinds`] are ineligible when failed.
    /// Pending and running jobs are never eligible, including running jobs
    /// whose lease has expired. Concurrently locked rows are skipped.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when `batch_size` is zero or above the maximum,
    /// [`StoreError::Database`] when the delete fails, and [`StoreError::InvalidData`] for an
    /// unknown returned status.
    pub async fn cleanup_terminal_jobs(
        &self,
        cutoffs: TerminalJobCutoffs,
        batch_size: u32,
    ) -> Result<TerminalJobCleanupOutcome, StoreError> {
        if batch_size == 0 || batch_size > MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE {
            return Err(StoreError::InvalidInput(format!(
                "terminal-job cleanup batch size must be between 1 and {MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE}"
            )));
        }

        let deleted_statuses: Vec<String> = sqlx::query_scalar(
            r#"WITH candidates AS (
                SELECT id FROM job_outbox
                WHERE NOT (job_type = ANY($6)) AND (
                    (status = 'succeeded' AND updated_at < $1)
                    OR (status = 'cancelled' AND updated_at < $2)
                    OR (status = 'failed' AND updated_at < $3 AND NOT (job_type = ANY($5)))
                )
                ORDER BY updated_at, id FOR UPDATE SKIP LOCKED LIMIT $4
            )
            DELETE FROM job_outbox AS job USING candidates
            WHERE job.id = candidates.id RETURNING job.status"#,
        )
        .bind(cutoffs.succeeded_before.to_sqlx())
        .bind(cutoffs.cancelled_before.to_sqlx())
        .bind(cutoffs.failed_before.to_sqlx())
        .bind(i64::from(batch_size))
        .bind(&self.retained_failed_kinds)
        .bind(&self.retained_kinds)
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::database)?;

        let mut outcome = TerminalJobCleanupOutcome::default();
        for status in deleted_statuses {
            match status.as_str() {
                "succeeded" => outcome.succeeded += 1,
                "cancelled" => outcome.cancelled += 1,
                "failed" => outcome.failed += 1,
                value => {
                    return Err(StoreError::InvalidData(format!(
                        "terminal-job cleanup returned status `{value}`"
                    )));
                }
            }
        }
        Ok(outcome)
    }
}

impl JobStore for PostgresJobStore {
    fn enqueue(
        &self,
        job: NewJob,
    ) -> impl Future<Output = Result<EnqueueOutcome, StoreError>> + Send {
        let pool = self.pool.clone();
        let tracer = self.tracer.clone();
        let enqueued = owned_operation(async move {
            validate_new_job(&job)?;
            tracer.prepare(&pool).await?;
            let job = tracer.stamp_clock(job).await;
            let mut transaction = pool.begin().await.map_err(StoreError::database)?;
            let (outcome, seq) = enqueue_on(&mut transaction, job).await?;
            if let Some(seq) = seq {
                tracer.enqueue(&mut transaction, &outcome.job, seq).await?;
            }
            transaction.commit().await.map_err(StoreError::database)?;
            Ok(outcome)
        });
        async move { enqueued.await.map(crate::capture::snapshot) }
    }

    fn claim_with_key_limit<'a>(
        &'a self,
        worker_id: &'a str,
        job_types: &'a [&'a str],
        now: Timestamp,
        lease_for: Duration,
        max_per_key: Option<NonZeroU32>,
    ) -> impl Future<Output = Result<Option<ClaimedJob>, StoreError>> + Send {
        let pool = self.pool.clone();
        let worker_id = worker_id.to_owned();
        let job_types = owned_job_types(job_types);
        let tracer = self.tracer.clone();
        owned_operation(async move {
            validate_worker_id(&worker_id)?;
            validate_job_types(&job_types.iter().map(String::as_str).collect::<Vec<_>>())?;
            let request = ClaimRequest {
                worker_id: &worker_id,
                job_types: &job_types,
                now,
                locked_until: lease_deadline(now, lease_for)?,
                max_per_key,
            };
            tracer.prepare(&pool).await?;
            let mut transaction = pool.begin().await.map_err(StoreError::database)?;
            let outcome = claim_on(&mut transaction, &request).await?;
            tracer
                .sweeps(&mut transaction, &worker_id, &outcome.swept)
                .await?;
            if let Some((job, seq)) = &outcome.claimed {
                tracer
                    .claim(&mut transaction, job, *seq, &worker_id, now)
                    .await?;
            }
            transaction.commit().await.map_err(StoreError::database)?;
            Ok(outcome.claimed.map(|(job, _)| job))
        })
    }

    async fn complete<'a>(
        &'a self,
        lease: &'a JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        self.tracer.prepare(&self.pool).await?;
        let mut transaction = self.tracer.begin(&self.pool).await?;
        let row = finish_on(
            transaction.conn(),
            LeaseKey::attempt(lease)?,
            JobStatus::Succeeded,
            false,
            now,
        )
        .await?;
        self.tracer
            .lease_write(
                transaction.conn(),
                LeaseWrite::Complete,
                lease,
                row.as_ref(),
            )
            .await?;
        transaction.commit().await?;
        Ok(row.is_some())
    }

    async fn record_failure<'a>(
        &'a self,
        lease: &'a JobLease,
        retryable: bool,
        retry_at: Timestamp,
        error: &'a str,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        let attempt = attempt_param(lease.attempt)?;
        self.tracer.prepare(&self.pool).await?;
        let mut transaction = self.tracer.begin(&self.pool).await?;
        let row = sqlx::query(concat!(
            "UPDATE job_outbox SET status = CASE WHEN $3 AND attempts < max_attempts THEN 'pending' ELSE 'failed' END, run_after = CASE WHEN $3 AND attempts < max_attempts THEN $4 ELSE run_after END, locked_by = NULL, locked_until = NULL, cancel_requested_at = NULL, last_error = $5, failure_reason = CASE WHEN $3 AND attempts < max_attempts THEN NULL WHEN $3 THEN 'attempts_exhausted' ELSE 'permanent' END, updated_at = GREATEST($6, created_at) WHERE id = $1 AND status = 'running' AND locked_by = $2 AND locked_until > $6 AND attempts = $7 AND NOT ($3 AND cancel_requested_at IS NOT NULL) RETURNING ",
            lease_state_columns!()
        ))
        .bind(lease.job_id)
        .bind(&lease.worker_id)
        .bind(retryable)
        .bind(retry_at.to_sqlx())
        .bind(bound_error(error))
        .bind(now.to_sqlx())
        .bind(attempt)
        .fetch_optional(transaction.conn())
        .await
        .map_err(StoreError::database)?;
        self.tracer
            .failure(transaction.conn(), lease, retryable, row.as_ref())
            .await?;
        transaction.commit().await?;
        row.map(|row| match row.try_get::<String, _>("status")?.as_str() {
            "pending" => Ok(FailureDisposition::Retry),
            "failed" => Ok(FailureDisposition::Failed),
            value => Err(StoreError::InvalidData(format!(
                "failure transition returned status `{value}`"
            ))),
        })
        .transpose()
    }

    async fn cancellation_requested(&self, job_id: Uuid) -> Result<bool, StoreError> {
        sqlx::query_scalar::<_, bool>(
            "SELECT cancel_requested_at IS NOT NULL FROM job_outbox WHERE id = $1",
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await
        .map(|value| value.unwrap_or(false))
        .map_err(StoreError::database)
    }

    async fn request_cancellation(&self, job_id: Uuid, now: Timestamp) -> Result<bool, StoreError> {
        self.tracer.prepare(&self.pool).await?;
        let mut transaction = self.tracer.begin(&self.pool).await?;
        let rows = sqlx::query(concat!(
            "UPDATE job_outbox SET ",
            cancellation_assignments!(),
            " WHERE id = $2 AND status IN ('pending', 'running') RETURNING ",
            lease_state_columns!()
        ))
        .bind(now.to_sqlx())
        .bind(job_id)
        .fetch_all(transaction.conn())
        .await
        .map_err(StoreError::database)?;
        self.tracer
            .cancel_requests(transaction.conn(), &rows)
            .await?;
        transaction.commit().await?;
        Ok(rows.len() == 1)
    }

    async fn cancel<'a>(&'a self, lease: &'a JobLease, now: Timestamp) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        self.tracer.prepare(&self.pool).await?;
        let mut transaction = self.tracer.begin(&self.pool).await?;
        let row = finish_on(
            transaction.conn(),
            LeaseKey::attempt(lease)?,
            JobStatus::Cancelled,
            true,
            now,
        )
        .await?;
        self.tracer
            .lease_write(transaction.conn(), LeaseWrite::Cancel, lease, row.as_ref())
            .await?;
        transaction.commit().await?;
        Ok(row.is_some())
    }

    async fn heartbeat<'a>(
        &'a self,
        lease: &'a JobLease,
        lease_for: Duration,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        let locked_until = lease_deadline(now, lease_for)?;
        let key = LeaseKey::attempt(lease)?;
        self.tracer.prepare(&self.pool).await?;
        let mut transaction = self.tracer.begin(&self.pool).await?;
        let row = heartbeat_on(transaction.conn(), key, locked_until, now).await?;
        self.tracer
            .lease_write(transaction.conn(), LeaseWrite::Extend, lease, row.as_ref())
            .await?;
        transaction.commit().await?;
        Ok(row.is_some())
    }

    async fn release<'a>(
        &'a self,
        lease: &'a JobLease,
        run_after: Timestamp,
        reason: ReleaseReason,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        release_on(
            &self.pool,
            LeaseKey::attempt(lease)?,
            run_after,
            reason,
            now,
        )
        .await
    }

    async fn oldest_pending_age<'a>(
        &'a self,
        job_types: &'a [&'a str],
        now: Timestamp,
    ) -> Result<Duration, StoreError> {
        validate_job_types(job_types)?;
        oldest_ready_age_on(&self.pool, &owned_job_types(job_types), now).await
    }

    async fn queue_depth<'a>(&'a self, job_types: &'a [&'a str]) -> Result<QueueDepth, StoreError> {
        validate_job_types(job_types)?;
        queue_depth_on(&self.pool, &owned_job_types(job_types)).await
    }

    fn ready(&self) -> impl Future<Output = Result<(), StoreError>> + Send {
        let pool = self.pool.clone();
        owned_operation(async move {
            let no_job_types: &[&str] = &[];
            let mut transaction = pool.begin().await.map_err(StoreError::database)?;
            sqlx::query(
                "SELECT id FROM job_outbox WHERE attempts < max_attempts AND cancel_requested_at IS NULL AND job_type = ANY($2) AND ((status = 'pending' AND run_after <= $1) OR (status = 'running' AND locked_until <= $1)) ORDER BY run_after, created_at, id FOR UPDATE SKIP LOCKED LIMIT 0",
            )
            .bind(jiff_sqlx::ToSqlx::to_sqlx(SystemClock.now()))
            .bind(no_job_types)
            .fetch_all(&mut *transaction)
            .await
            .map(|_| ())
            .map_err(StoreError::database)
        })
    }
}

fn owned_job_types(job_types: &[&str]) -> Vec<String> {
    job_types.iter().map(|kind| (*kind).to_owned()).collect()
}

async fn owned_operation<T: Send + 'static>(
    operation: impl Future<Output = Result<T, StoreError>> + Send + 'static,
) -> Result<T, StoreError> {
    tokio::spawn(operation.in_current_span())
        .await
        .map_err(StoreError::Task)?
}

async fn request_cancellation_by_key_on(
    connection: &mut PgConnection,
    job_type: &str,
    key: &str,
    now: Timestamp,
) -> Result<CancellationOutcome, StoreError> {
    let statuses: Vec<String> = sqlx::query_scalar(concat!(
        "UPDATE job_outbox SET ",
        cancellation_assignments!(),
        " WHERE job_type = $2 AND idempotency_key = $3 AND status IN ('pending', 'running') RETURNING status"
    ))
    .bind(now.to_sqlx())
    .bind(job_type)
    .bind(key)
    .fetch_all(connection)
    .await
    .map_err(StoreError::database)?;
    count_cancellation_statuses(statuses)
}

async fn request_cancellation_by_key_prefix_on(
    connection: &mut PgConnection,
    job_type: &str,
    prefix: &str,
    now: Timestamp,
) -> Result<CancellationOutcome, StoreError> {
    let statuses: Vec<String> = sqlx::query_scalar(concat!(
        "UPDATE job_outbox SET ",
        cancellation_assignments!(),
        " WHERE job_type = $2 AND left(idempotency_key, char_length($3)) = $3 AND status IN ('pending', 'running') RETURNING status"
    ))
    .bind(now.to_sqlx())
    .bind(job_type)
    .bind(prefix)
    .fetch_all(connection)
    .await
    .map_err(StoreError::database)?;
    count_cancellation_statuses(statuses)
}

fn count_cancellation_statuses(statuses: Vec<String>) -> Result<CancellationOutcome, StoreError> {
    let mut outcome = CancellationOutcome::default();
    for status in statuses {
        match status.as_str() {
            "cancelled" | "failed" => outcome.cancelled_pending += 1,
            "running" => outcome.cancellation_requested_running += 1,
            value => {
                return Err(StoreError::InvalidData(format!(
                    "cancellation returned status `{value}`"
                )));
            }
        }
    }
    Ok(outcome)
}

fn row_to_job(row: &sqlx::postgres::PgRow) -> Result<Job, StoreError> {
    let attempts = row.try_get::<i32, _>("attempts")?;
    let max_attempts = row.try_get::<i32, _>("max_attempts")?;
    let deferrals = row.try_get::<i32, _>("deferrals")?;
    Ok(Job {
        id: row.try_get("id")?,
        job_type: row.try_get("job_type")?,
        payload: row.try_get("payload")?,
        status: parse_status(&row.try_get::<String, _>("status")?)?,
        attempts: u32::try_from(attempts)
            .map_err(|_| StoreError::InvalidData(format!("negative attempt count {attempts}")))?,
        max_attempts: u32::try_from(max_attempts).map_err(|_| {
            StoreError::InvalidData(format!("negative maximum attempt count {max_attempts}"))
        })?,
        run_after: row.try_get::<SqlTimestamp, _>("run_after")?.to_jiff(),
        locked_by: row.try_get("locked_by")?,
        locked_until: row
            .try_get::<Option<SqlTimestamp>, _>("locked_until")?
            .map(SqlTimestamp::to_jiff),
        idempotency_key: row.try_get("idempotency_key")?,
        dedupe_key: row.try_get("dedupe_key")?,
        pending_dedupe_key: row.try_get("pending_dedupe_key")?,
        last_error: row.try_get("last_error")?,
        failure_reason: row
            .try_get::<Option<String>, _>("failure_reason")?
            .as_deref()
            .map(parse_failure_reason)
            .transpose()?,
        cancel_requested_at: row
            .try_get::<Option<SqlTimestamp>, _>("cancel_requested_at")?
            .map(SqlTimestamp::to_jiff),
        deferrals: u32::try_from(deferrals)
            .map_err(|_| StoreError::InvalidData(format!("negative deferral count {deferrals}")))?,
        concurrency_key: row.try_get("concurrency_key")?,
        trace_context: row
            .try_get::<Option<Value>, _>("trace_context")?
            .and_then(stored_trace_context),
        created_at: row.try_get::<SqlTimestamp, _>("created_at")?.to_jiff(),
        updated_at: row.try_get::<SqlTimestamp, _>("updated_at")?.to_jiff(),
    })
}

/// A trace context that does not parse is dropped: tracing must never fail a job.
fn stored_trace_context(value: Value) -> Option<baukit_telemetry::TraceContext> {
    serde_json::from_value(value).ok()
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::database(error)
    }
}

#[cfg(test)]
mod tests;
