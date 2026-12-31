use std::{
    collections::BTreeMap,
    future::Future,
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use jiff::Timestamp;
use uuid::Uuid;

use super::lease::{claim_param, lease_deadline};
use super::requeue::validate_requeue;
use super::validation::{bound_error, validate_job_types, validate_new_job, validate_worker_id};
use crate::failure_log::{DEFERRAL_LIMIT_REACHED, FailedAttempt};
use crate::{
    ClaimedJob, EnqueueOutcome, FailureDisposition, Job, JobFailureReason, JobLease, JobStatus,
    JobStore, NewJob, QueueDepth, ReleaseReason, StoreError,
};

const EXPIRED_FINAL_ATTEMPT_ERROR: &str = "lease_expired";

/// [`JobStore`] held in memory with the transitions of [`crate::PostgresJobStore`], behind the
/// `test-support` feature.
///
/// `adapter_vs_fake` in this crate runs generated command streams against both stores and
/// requires equal results and equal rows after every step. Where the fake cannot match
/// PostgreSQL, the streams leave the case out:
///
/// - Every call runs under one lock, so calls are serializable. The PostgreSQL claim can
///   return no job while a concurrent claim holds the candidate's concurrency key or row
///   lock; the fake never sees a concurrent claim.
/// - Timestamps keep nanoseconds. PostgreSQL keeps microseconds, so the streams use
///   whole-second instants.
/// - A duplicate job id is accepted as a second row. PostgreSQL rejects it with a
///   primary-key error, so the streams give every enqueue a fresh id.
/// - The PostgreSQL-only inherent operations (deduplicated enqueue, cleanup, transactional
///   variants, JobLease trace events) have no counterpart here. No row has a dedupe key, so
///   [`Self::requeue_failed_at`] requeues every failed row it is given.
///
/// Clones share one set of rows.
#[derive(Clone, Debug, Default)]
pub struct MemoryJobStore {
    jobs: Arc<Mutex<Vec<Job>>>,
    cancelled_failures: Arc<Mutex<BTreeMap<String, String>>>,
}

impl MemoryJobStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ends every job of `job_type` as failed with `error` where a cancellation would end it. It is
    /// the twin of a product trigger on `job_outbox`, such as `erasure_job_cancelled` of
    /// baukit-erasure.
    pub fn fail_cancelled(&self, job_type: &str, error: &str) {
        self.cancelled_failures()
            .insert(job_type.to_owned(), error.to_owned());
    }

    /// Every row in insertion order, for assertions.
    #[must_use]
    pub fn jobs(&self) -> Vec<Job> {
        self.rows().clone()
    }

    /// Deletes the row of `job_id`, as a handler deletes a finished job's outbox row.
    /// Returns whether the row existed.
    pub fn delete(&self, job_id: Uuid) -> bool {
        let mut rows = self.rows();
        let before = rows.len();
        rows.retain(|row| row.id != job_id);
        rows.len() != before
    }

    /// Moves a pending job's `run_after` back to `at`, so a worker can claim it now.
    /// Running and finished jobs keep theirs.
    pub fn release_pending(&self, job_id: Uuid, at: Timestamp) {
        let mut rows = self.rows();
        if let Some(row) = rows
            .iter_mut()
            .find(|row| row.id == job_id && row.status == JobStatus::Pending)
        {
            row.run_after = row.run_after.min(at);
        }
    }

    /// Returns failed jobs of `job_type` among `ids` to pending, ready at `now`, like
    /// [`crate::PostgresJobStore::requeue_failed_at`]. Ids of other types or statuses are
    /// ignored, and `claims` keeps its value. Returns the requeued ids in insertion order.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid `job_type` or when `ids` is empty or
    /// longer than [`crate::MAX_REQUEUE_BATCH_SIZE`].
    pub fn requeue_failed_at(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        validate_requeue(job_type, ids)?;
        let mut rows = self.rows();
        let failed = rows.iter_mut().filter(|row| {
            row.status == JobStatus::Failed && row.job_type == job_type && ids.contains(&row.id)
        });
        Ok(failed
            .map(|row| {
                row.status = JobStatus::Pending;
                row.attempts = 0;
                row.deferrals = 0;
                row.run_after = now;
                unlock(row);
                row.cancel_requested_at = None;
                row.last_error = None;
                row.failure_reason = None;
                touch(row, now);
                row.id
            })
            .collect())
    }

    /// Whether `lease` still owns a running job that has no cancellation request.
    pub fn owns_lease(&self, lease: &JobLease, now: Timestamp) -> bool {
        self.rows()
            .iter()
            .any(|row| row.id == lease.job_id && owns(row, lease, now, false))
    }

    /// [`Self::owns_lease`] whether or not a cancellation is requested.
    pub fn owns_lease_despite_cancellation(&self, lease: &JobLease, now: Timestamp) -> bool {
        self.rows()
            .iter()
            .any(|row| row.id == lease.job_id && owns(row, lease, now, true))
    }

    /// [`JobStore::complete`] for a job whose cancellation may be requested, like
    /// [`crate::PostgresJobStore::complete_lease_despite_cancellation_in_transaction`].
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid worker id or attempt.
    pub fn complete_despite_cancellation(
        &self,
        lease: &JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.finish(lease, JobStatus::Succeeded, true, now)
    }

    fn cancelled_failures(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.cancelled_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Fails `row` when its type is registered with [`Self::fail_cancelled`].
    fn fail_registered(&self, row: &mut Job) {
        if let Some(error) = self.cancelled_failures().get(&row.job_type) {
            row.status = JobStatus::Failed;
            row.failure_reason = Some(JobFailureReason::Permanent);
            row.last_error = Some(error.clone());
        }
    }

    fn rows(&self) -> MutexGuard<'_, Vec<Job>> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enqueue_now(&self, job: NewJob) -> Result<EnqueueOutcome, StoreError> {
        validate_new_job(&job)?;
        let mut rows = self.rows();
        if let Some(key) = &job.idempotency_key
            && let Some(existing) = rows.iter().find(|row| {
                row.job_type == job.job_type && row.idempotency_key.as_ref() == Some(key)
            })
        {
            return Ok(EnqueueOutcome {
                job: existing.clone(),
                created: false,
            });
        }
        let row = new_row(job);
        rows.push(row.clone());
        Ok(EnqueueOutcome {
            job: row,
            created: true,
        })
    }

    fn claim_now(
        &self,
        worker_id: &str,
        job_types: &[&str],
        now: Timestamp,
        lease_for: Duration,
        max_per_key: Option<NonZeroU32>,
    ) -> Result<Option<ClaimedJob>, StoreError> {
        validate_worker_id(worker_id)?;
        validate_job_types(job_types)?;
        let locked_until = lease_deadline(now, lease_for)?;
        let mut rows = self.rows();
        self.sweep_expired(&mut rows, now);
        let Some(index) = candidate(&rows, job_types, now, max_per_key) else {
            return Ok(None);
        };
        let Some(row) = rows.get_mut(index) else {
            return Ok(None);
        };
        row.status = JobStatus::Running;
        row.pending_dedupe_key = None;
        row.attempts = row.attempts.saturating_add(1);
        row.claims = row.claims.saturating_add(1);
        row.locked_by = Some(worker_id.to_owned());
        row.locked_until = Some(locked_until);
        row.last_error = None;
        row.failure_reason = None;
        touch(row, now);
        Ok(Some(row.clone()))
    }

    /// The two expiry sweeps every claim runs first, for every job type.
    fn sweep_expired(&self, rows: &mut [Job], now: Timestamp) {
        for row in rows.iter_mut() {
            if lease_expired(row, now) && row.cancel_requested_at.is_some() {
                row.status = JobStatus::Cancelled;
                unlock(row);
                row.cancel_requested_at = None;
                touch(row, now);
                self.fail_registered(row);
                log_if_failed(row);
            }
        }
        for row in rows.iter_mut() {
            if lease_expired(row, now) && row.attempts >= row.max_attempts {
                row.status = JobStatus::Failed;
                unlock(row);
                row.cancel_requested_at = None;
                row.last_error
                    .get_or_insert_with(|| EXPIRED_FINAL_ATTEMPT_ERROR.to_owned());
                row.failure_reason = Some(JobFailureReason::AttemptsExhausted);
                touch(row, now);
                log_failed(row, EXPIRED_FINAL_ATTEMPT_ERROR);
            }
        }
    }

    fn with_owned_row<T>(
        &self,
        lease: &JobLease,
        now: Timestamp,
        allow_cancellation: bool,
        write: impl FnOnce(&mut Job) -> T,
    ) -> Result<Option<T>, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        claim_param(lease.claim)?;
        let mut rows = self.rows();
        Ok(rows
            .iter_mut()
            .find(|row| row.id == lease.job_id && owns(row, lease, now, allow_cancellation))
            .map(write))
    }

    fn finish(
        &self,
        lease: &JobLease,
        status: JobStatus,
        allow_cancellation: bool,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.with_owned_row(lease, now, allow_cancellation, |row| {
            row.status = status;
            unlock(row);
            row.cancel_requested_at = None;
            row.last_error = None;
            row.failure_reason = None;
            touch(row, now);
            if status == JobStatus::Cancelled {
                self.fail_registered(row);
                log_if_failed(row);
            }
        })
        .map(|row| row.is_some())
    }

    fn record_failure_now(
        &self,
        lease: &JobLease,
        retryable: bool,
        retry_at: Timestamp,
        error: &str,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.with_owned_row(lease, now, !retryable, |row| {
            let retry = retryable && row.attempts < row.max_attempts;
            row.cancel_requested_at = None;
            unlock(row);
            row.last_error = Some(bound_error(error));
            touch(row, now);
            if retry {
                row.status = JobStatus::Pending;
                row.run_after = retry_at;
                row.failure_reason = None;
                return FailureDisposition::Retry;
            }
            row.status = JobStatus::Failed;
            row.failure_reason = Some(if retryable {
                JobFailureReason::AttemptsExhausted
            } else {
                JobFailureReason::Permanent
            });
            FailureDisposition::Failed
        })
    }

    fn request_cancellation_now(&self, job_id: Uuid, now: Timestamp) -> bool {
        let mut rows = self.rows();
        let Some(row) = rows.iter_mut().find(|row| {
            row.id == job_id && matches!(row.status, JobStatus::Pending | JobStatus::Running)
        }) else {
            return false;
        };
        if row.status == JobStatus::Pending {
            row.status = JobStatus::Cancelled;
            unlock(row);
            row.cancel_requested_at = None;
            self.fail_registered(row);
            log_if_failed(row);
        } else {
            row.cancel_requested_at = Some(now);
        }
        touch(row, now);
        true
    }

    fn heartbeat_now(
        &self,
        lease: &JobLease,
        lease_for: Duration,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        let locked_until = lease_deadline(now, lease_for)?;
        self.with_owned_row(lease, now, true, |row| {
            row.locked_until = Some(locked_until)
        })
        .map(|row| row.is_some())
    }

    fn release_now(
        &self,
        lease: &JobLease,
        run_after: Timestamp,
        reason: ReleaseReason,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.with_owned_row(lease, now, false, |row| {
            let exhausted = reason.consumes_attempt() && row.attempts >= row.max_attempts;
            unlock(row);
            touch(row, now);
            if reason.counts_deferral() {
                row.deferrals = row.deferrals.saturating_add(1);
            }
            if exhausted {
                row.status = JobStatus::Failed;
                row.failure_reason = Some(JobFailureReason::AttemptsExhausted);
                row.last_error
                    .get_or_insert_with(|| DEFERRAL_LIMIT_REACHED.to_owned());
                return FailureDisposition::Failed;
            }
            row.status = JobStatus::Pending;
            row.run_after = run_after;
            row.failure_reason = None;
            if !reason.consumes_attempt() {
                row.attempts = row.attempts.saturating_sub(1);
            }
            FailureDisposition::Retry
        })
    }

    fn oldest_pending_age_now(
        &self,
        job_types: &[&str],
        now: Timestamp,
    ) -> Result<Duration, StoreError> {
        validate_job_types(job_types)?;
        let oldest = self
            .rows()
            .iter()
            .filter(|row| {
                row.status == JobStatus::Pending
                    && row.run_after <= now
                    && job_types.contains(&row.job_type.as_str())
            })
            .map(|row| row.run_after)
            .min();
        let seconds = oldest.map_or(0.0, |oldest| now.duration_since(oldest).as_secs_f64());
        Duration::try_from_secs_f64(seconds.max(0.0))
            .map_err(|_| StoreError::InvalidData(format!("queue age `{seconds}` is out of range")))
    }

    fn queue_depth_now(&self, job_types: &[&str]) -> Result<QueueDepth, StoreError> {
        validate_job_types(job_types)?;
        let mut depth = QueueDepth::default();
        for row in self
            .rows()
            .iter()
            .filter(|row| job_types.contains(&row.job_type.as_str()))
        {
            let counter = match row.status {
                JobStatus::Pending => &mut depth.pending,
                JobStatus::Running => &mut depth.running,
                JobStatus::Failed => &mut depth.failed,
                JobStatus::Succeeded | JobStatus::Cancelled => continue,
            };
            *counter = counter.saturating_add(1);
        }
        Ok(depth)
    }
}

fn new_row(job: NewJob) -> Job {
    let trace_context = if job.trace_context.is_empty() {
        None
    } else {
        serde_json::to_value(&job.trace_context)
            .ok()
            .and_then(|value| serde_json::from_value(value).ok())
    };
    Job {
        id: job.id,
        job_type: job.job_type,
        payload: job.payload,
        status: JobStatus::Pending,
        attempts: 0,
        claims: 0,
        max_attempts: job.max_attempts,
        run_after: job.run_after,
        locked_by: None,
        locked_until: None,
        idempotency_key: job.idempotency_key,
        dedupe_key: None,
        pending_dedupe_key: None,
        last_error: None,
        failure_reason: None,
        cancel_requested_at: None,
        deferrals: 0,
        concurrency_key: job.concurrency_key,
        trace_context,
        created_at: job.created_at,
        updated_at: job.created_at,
    }
}

/// Writes the log line of a job that ended as failed outside [`JobStore::record_failure`].
fn log_if_failed(row: &Job) {
    if row.status == JobStatus::Failed {
        log_failed(row, row.last_error.as_deref().unwrap_or_default());
    }
}

fn log_failed(row: &Job, error: &str) {
    FailedAttempt {
        job_id: row.id,
        job_kind: &row.job_type,
        attempt: i64::from(row.attempts),
        max_attempts: i64::from(row.max_attempts),
        error,
    }
    .log_final();
}

fn touch(row: &mut Job, now: Timestamp) {
    row.updated_at = now.max(row.created_at);
}

fn unlock(row: &mut Job) {
    row.locked_by = None;
    row.locked_until = None;
}

fn lease_live(row: &Job, now: Timestamp) -> bool {
    row.status == JobStatus::Running && row.locked_until.is_some_and(|until| until > now)
}

fn lease_expired(row: &Job, now: Timestamp) -> bool {
    row.status == JobStatus::Running && row.locked_until.is_some_and(|until| until <= now)
}

fn owns(row: &Job, lease: &JobLease, now: Timestamp, allow_cancellation: bool) -> bool {
    lease_live(row, now)
        && row.locked_by.as_deref() == Some(lease.worker_id.as_str())
        && row.claims == lease.claim
        && (allow_cancellation || row.cancel_requested_at.is_none())
}

/// The oldest claimable row, ordered like the PostgreSQL candidate query.
fn candidate(
    rows: &[Job],
    job_types: &[&str],
    now: Timestamp,
    max_per_key: Option<NonZeroU32>,
) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            row.attempts < row.max_attempts
                && row.cancel_requested_at.is_none()
                && job_types.contains(&row.job_type.as_str())
                && ((row.status == JobStatus::Pending && row.run_after <= now)
                    || lease_expired(row, now))
                && key_has_room(rows, row, now, max_per_key)
        })
        .min_by_key(|(_, row)| (row.run_after, row.created_at, row.id))
        .map(|(index, _)| index)
}

fn key_has_room(rows: &[Job], row: &Job, now: Timestamp, max_per_key: Option<NonZeroU32>) -> bool {
    let (Some(limit), Some(key)) = (max_per_key, row.concurrency_key.as_deref()) else {
        return true;
    };
    let live = rows
        .iter()
        .filter(|other| other.concurrency_key.as_deref() == Some(key) && lease_live(other, now))
        .count();
    u64::try_from(live).unwrap_or(u64::MAX) < u64::from(limit.get())
}

impl JobStore for MemoryJobStore {
    async fn enqueue(&self, job: NewJob) -> Result<EnqueueOutcome, StoreError> {
        self.enqueue_now(job).map(crate::capture::snapshot)
    }

    async fn claim_with_key_limit<'a>(
        &'a self,
        worker_id: &'a str,
        job_types: &'a [&'a str],
        now: Timestamp,
        lease_for: Duration,
        max_per_key: Option<NonZeroU32>,
    ) -> Result<Option<ClaimedJob>, StoreError> {
        self.claim_now(worker_id, job_types, now, lease_for, max_per_key)
    }

    async fn complete<'a>(
        &'a self,
        lease: &'a JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.finish(lease, JobStatus::Succeeded, false, now)
    }

    async fn record_failure<'a>(
        &'a self,
        lease: &'a JobLease,
        retryable: bool,
        retry_at: Timestamp,
        error: &'a str,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.record_failure_now(lease, retryable, retry_at, error, now)
    }

    async fn cancellation_requested(&self, job_id: Uuid) -> Result<bool, StoreError> {
        Ok(self
            .rows()
            .iter()
            .any(|row| row.id == job_id && row.cancel_requested_at.is_some()))
    }

    async fn completed_by<'a>(&'a self, lease: &'a JobLease) -> Result<bool, StoreError> {
        Ok(self.rows().iter().any(|row| {
            row.id == lease.job_id
                && row.status == JobStatus::Succeeded
                && row.claims == lease.claim
        }))
    }

    async fn request_cancellation(&self, job_id: Uuid, now: Timestamp) -> Result<bool, StoreError> {
        Ok(self.request_cancellation_now(job_id, now))
    }

    async fn cancel<'a>(&'a self, lease: &'a JobLease, now: Timestamp) -> Result<bool, StoreError> {
        self.finish(lease, JobStatus::Cancelled, true, now)
    }

    async fn heartbeat<'a>(
        &'a self,
        lease: &'a JobLease,
        lease_for: Duration,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.heartbeat_now(lease, lease_for, now)
    }

    async fn release<'a>(
        &'a self,
        lease: &'a JobLease,
        run_after: Timestamp,
        reason: ReleaseReason,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.release_now(lease, run_after, reason, now)
    }

    async fn oldest_pending_age<'a>(
        &'a self,
        job_types: &'a [&'a str],
        now: Timestamp,
    ) -> Result<Duration, StoreError> {
        self.oldest_pending_age_now(job_types, now)
    }

    async fn queue_depth<'a>(&'a self, job_types: &'a [&'a str]) -> Result<QueueDepth, StoreError> {
        self.queue_depth_now(job_types)
    }

    fn ready(&self) -> impl Future<Output = Result<(), StoreError>> + Send {
        std::future::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use baukit_telemetry::testing::TraceCapture;
    use serde_json::json;

    use super::*;

    const LEASE: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_lease_is_over_once_its_job_was_released_and_claimed_again() {
        let store = MemoryJobStore::new();
        let now = Timestamp::now();
        let (job, first) = claimed_again_after(&store, now, async |lease| {
            let released = store.release(lease, now, ReleaseReason::Deferred, now);
            released.await.expect("released");
        })
        .await;
        assert_eq!((job.attempts, job.claims), (1, 2));
        assert!(!store.complete(&first, now).await.expect("answered"));
    }

    #[tokio::test]
    async fn a_lease_is_over_once_its_job_was_requeued_and_claimed_again() {
        let store = MemoryJobStore::new();
        let now = Timestamp::now();
        let (job, first) = claimed_again_after(&store, now, async |lease| {
            let failed = store.record_failure(lease, false, now, "failed", now);
            failed.await.expect("failed");
            let ids = [lease.job_id];
            let requeued = store.requeue_failed_at("lease.job", &ids, now);
            assert_eq!(requeued.expect("requeued"), ids);
        })
        .await;
        assert_eq!((job.attempts, job.claims), (1, 2));
        assert!(!store.complete(&first, now).await.expect("answered"));
    }

    #[tokio::test]
    async fn a_stale_lease_from_the_same_worker_cannot_mutate_or_claim_completion() {
        let store = MemoryJobStore::new();
        let now = Timestamp::now();
        let (second_job, first) = claimed_again_after(&store, now, async |lease| {
            let released = store.release(lease, now, ReleaseReason::Deferred, now);
            released.await.expect("released");
        })
        .await;
        let second = JobLease::of(&second_job, "worker-a");
        assert_eq!((second_job.attempts, second_job.claims), (1, 2));

        assert!(
            !store
                .heartbeat(&first, LEASE, now)
                .await
                .expect("heartbeat")
        );
        assert_eq!(
            store
                .release(&first, now, ReleaseReason::Deferred, now)
                .await
                .expect("release"),
            None
        );
        assert_eq!(
            store
                .record_failure(&first, true, now, "stale", now)
                .await
                .expect("retryable failure"),
            None
        );
        assert_eq!(
            store
                .record_failure(&first, false, now, "stale", now)
                .await
                .expect("permanent failure"),
            None
        );
        assert!(!store.cancel(&first, now).await.expect("cancel"));

        assert!(store.complete(&second, now).await.expect("complete"));
        assert!(
            !store
                .completed_by(&first)
                .await
                .expect("completed_by first")
        );
        assert!(
            store
                .completed_by(&second)
                .await
                .expect("completed_by second")
        );
    }

    async fn claimed_again_after(
        store: &MemoryJobStore,
        now: Timestamp,
        end: impl AsyncFnOnce(&JobLease),
    ) -> (ClaimedJob, JobLease) {
        let job = NewJob::new_at("lease.job", json!({}), 3, now);
        store.enqueue(job).await.expect("enqueued");
        let claim = async || {
            let claimed = store.claim("worker-a", &["lease.job"], now, LEASE).await;
            claimed.expect("answered").expect("claimed")
        };
        let first = JobLease::of(&claim().await, "worker-a");
        end(&first).await;
        (claim().await, first)
    }

    #[tokio::test]
    async fn an_expired_last_lease_is_logged_as_such_when_the_row_has_an_earlier_error() {
        let store = MemoryJobStore::new();
        let capture = TraceCapture::install();
        let now = Timestamp::now();
        let job = NewJob::new_at("logged.job", json!({}), 1, now);
        store.enqueue(job).await.expect("enqueued");
        let claimed = store.claim("worker-a", &["logged.job"], now, LEASE).await;
        assert!(claimed.expect("claimed").is_some());
        store.rows()[0].last_error = Some("provider_busy".to_owned());

        let later = now + LEASE;
        let claimed = store.claim("worker-b", &["other.job"], later, LEASE).await;
        assert!(claimed.expect("claimed").is_none());

        let mut lines = capture.log_lines();
        lines.retain(|line| line["message"] == "job failed");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["error_code"], "lease_expired");
        assert_eq!(store.jobs()[0].last_error.as_deref(), Some("provider_busy"));
    }
}
