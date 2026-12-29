//! Lease and lifecycle conformance for [`JobStore`] implementations.
//!
//! [`check_job_store_conformance`] drives the contract the worker runner relies on: claim
//! order and attempt counting, lease ownership, expiry and reclaim, retries, cancellation,
//! heartbeats, release and the per-key limit. Every scenario uses its own job types, so the
//! check runs on a store that already holds other rows.

use std::{fmt, num::NonZeroU32, time::Duration};

use baukit_jobs::{
    FailureDisposition, JobLease, JobStatus, JobStore, NewJob, QueueDepth, ReleaseReason,
};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);
const WORKER_A: &str = "conformance-worker-a";
const WORKER_B: &str = "conformance-worker-b";

/// A job-store contract violation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobStoreConformanceError {
    /// The scenario that failed.
    pub scenario: &'static str,
    /// What the store did instead.
    pub detail: String,
}

impl fmt::Display for JobStoreConformanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.scenario, self.detail)
    }
}

impl std::error::Error for JobStoreConformanceError {}

/// Panics with the violation when [`check_job_store_conformance`] fails.
pub async fn assert_job_store_conformance(store: &impl JobStore) {
    if let Err(error) = check_job_store_conformance(store).await {
        panic!("job store conformance failed: {error}");
    }
}

/// Runs every job-store scenario against `store`.
///
/// # Errors
///
/// Returns the first [`JobStoreConformanceError`] found.
pub async fn check_job_store_conformance(
    store: &impl JobStore,
) -> Result<(), JobStoreConformanceError> {
    let start = whole_second(Timestamp::now());
    claims_oldest_ready_job_of_its_types(store, start).await?;
    idempotency_key_returns_the_first_row(store, start).await?;
    expired_lease_is_reclaimed_and_the_stale_attempt_loses(store, start).await?;
    failures_retry_until_attempts_run_out(store, start).await?;
    cancellation_stops_pending_and_flags_running_jobs(store, start).await?;
    heartbeat_and_release_keep_the_attempt_count(store, start).await?;
    key_limit_holds_back_a_full_key(store, start).await
}

async fn claims_oldest_ready_job_of_its_types(
    store: &impl JobStore,
    now: Timestamp,
) -> Result<(), JobStoreConformanceError> {
    const SCENARIO: &str = "claim order";
    let kind = job_type("order");
    let other = job_type("order-other");
    let late = enqueue(store, SCENARIO, job(&kind, now, 3).run_after(at(now, 60))).await?;
    let older = enqueue(store, SCENARIO, job(&kind, at(now, -10), 3)).await?;
    let newer = enqueue(store, SCENARIO, job(&kind, now, 3)).await?;
    enqueue(store, SCENARIO, job(&other, at(now, -20), 3)).await?;
    let mut claimed = Vec::new();
    while let Some(job) = claim(store, SCENARIO, WORKER_A, &kind, now, None).await? {
        ensure(job.attempts == 1, SCENARIO, || {
            format!("attempts {}", job.attempts)
        })?;
        claimed.push(job.id);
    }
    ensure(claimed == [older, newer], SCENARIO, || {
        format!("claimed {claimed:?}, expected the older then the newer ready job, not {late}")
    })?;
    let depth = queue_depth(store, SCENARIO, &other).await?;
    ensure(
        depth
            == QueueDepth {
                pending: 1,
                running: 0,
                failed: 0,
            },
        SCENARIO,
        || format!("a job of another type changed: {depth:?}"),
    )
}

async fn idempotency_key_returns_the_first_row(
    store: &impl JobStore,
    now: Timestamp,
) -> Result<(), JobStoreConformanceError> {
    const SCENARIO: &str = "idempotency key";
    let kind = job_type("idempotent");
    let first = store
        .enqueue(job(&kind, now, 3).idempotency_key("once"))
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    let second = store
        .enqueue(job(&kind, now, 3).idempotency_key("once"))
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(
        first.created && !second.created && second.job.id == first.job.id,
        SCENARIO,
        || {
            format!(
                "first created {}, second created {}",
                first.created, second.created
            )
        },
    )
}

async fn expired_lease_is_reclaimed_and_the_stale_attempt_loses(
    store: &impl JobStore,
    now: Timestamp,
) -> Result<(), JobStoreConformanceError> {
    const SCENARIO: &str = "lease expiry";
    let kind = job_type("expiry");
    let id = enqueue(store, SCENARIO, job(&kind, now, 3)).await?;
    let first = claimed(store, SCENARIO, WORKER_A, &kind, now).await?;
    let early = claim(store, SCENARIO, WORKER_B, &kind, at(now, 1), None).await?;
    ensure(early.is_none(), SCENARIO, || {
        "a live lease was claimed twice".to_owned()
    })?;
    let after_expiry = at(now, 31);
    let second = claimed(store, SCENARIO, WORKER_B, &kind, after_expiry).await?;
    ensure(second.claim > first.claim, SCENARIO, || {
        format!(
            "claim {} was followed by claim {}",
            first.claim, second.claim
        )
    })?;
    let stale = store
        .complete(&first, after_expiry)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(!stale, SCENARIO, || {
        "the expired attempt completed the job".to_owned()
    })?;
    let done = store
        .complete(&second, after_expiry)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(done, SCENARIO, || {
        format!("the owner could not complete {id}")
    })
}

async fn failures_retry_until_attempts_run_out(
    store: &impl JobStore,
    now: Timestamp,
) -> Result<(), JobStoreConformanceError> {
    const SCENARIO: &str = "retries";
    let kind = job_type("retry");
    enqueue(store, SCENARIO, job(&kind, now, 2)).await?;
    let first = claimed(store, SCENARIO, WORKER_A, &kind, now).await?;
    let retry_at = at(now, 5);
    let disposition = store
        .record_failure(&first, true, retry_at, "boom", now)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(
        disposition == Some(FailureDisposition::Retry),
        SCENARIO,
        || format!("first failure: {disposition:?}"),
    )?;
    let before_retry = claim(store, SCENARIO, WORKER_A, &kind, at(now, 4), None).await?;
    ensure(before_retry.is_none(), SCENARIO, || {
        "claimed before retry_at".to_owned()
    })?;
    let second = claimed(store, SCENARIO, WORKER_A, &kind, retry_at).await?;
    let disposition = store
        .record_failure(&second, true, at(now, 10), "boom", retry_at)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(
        disposition == Some(FailureDisposition::Failed),
        SCENARIO,
        || format!("final failure: {disposition:?}"),
    )?;
    let depth = queue_depth(store, SCENARIO, &kind).await?;
    ensure(depth.failed == 1 && depth.pending == 0, SCENARIO, || {
        format!("{depth:?}")
    })
}

async fn cancellation_stops_pending_and_flags_running_jobs(
    store: &impl JobStore,
    now: Timestamp,
) -> Result<(), JobStoreConformanceError> {
    const SCENARIO: &str = "cancellation";
    let kind = job_type("cancel");
    let pending = enqueue(store, SCENARIO, job(&kind, now, 3).run_after(at(now, 60))).await?;
    let requested = store
        .request_cancellation(pending, now)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(requested, SCENARIO, || {
        "pending job refused cancellation".to_owned()
    })?;
    let running_id = enqueue(store, SCENARIO, job(&kind, now, 3)).await?;
    let lease = claimed(store, SCENARIO, WORKER_A, &kind, now).await?;
    let flagged = store
        .request_cancellation(running_id, now)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(flagged, SCENARIO, || {
        "running job refused a cancellation request".to_owned()
    })?;
    let seen = store
        .cancellation_requested(running_id)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(seen, SCENARIO, || {
        "running job shows no cancellation request".to_owned()
    })?;
    let released = store
        .release(&lease, now, ReleaseReason::Shutdown, now)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(released.is_none(), SCENARIO, || {
        "released a job with a cancellation request".to_owned()
    })?;
    let retried = store
        .record_failure(&lease, true, now, "attempt failed", now)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(retried.is_none(), SCENARIO, || {
        "a retryable failure dropped the cancellation request".to_owned()
    })?;
    let cancelled = store
        .cancel(&lease, now)
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(cancelled, SCENARIO, || {
        "the owner could not acknowledge the cancellation".to_owned()
    })?;
    let late = claim(store, SCENARIO, WORKER_A, &kind, at(now, 120), None).await?;
    ensure(late.is_none(), SCENARIO, || {
        "a cancelled job was claimed".to_owned()
    })
}

async fn heartbeat_and_release_keep_the_attempt_count(
    store: &impl JobStore,
    now: Timestamp,
) -> Result<(), JobStoreConformanceError> {
    const SCENARIO: &str = "heartbeat and release";
    let kind = job_type("heartbeat");
    enqueue(store, SCENARIO, job(&kind, now, 3)).await?;
    let lease = claimed(store, SCENARIO, WORKER_A, &kind, now).await?;
    let extended = store
        .heartbeat(&lease, LEASE, at(now, 20))
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(extended, SCENARIO, || {
        "the owner could not extend its lease".to_owned()
    })?;
    let still_owned = claim(store, SCENARIO, WORKER_B, &kind, at(now, 40), None).await?;
    ensure(still_owned.is_none(), SCENARIO, || {
        "an extended lease was claimed".to_owned()
    })?;
    let released = store
        .release(&lease, at(now, 40), ReleaseReason::Shutdown, at(now, 40))
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(
        released == Some(FailureDisposition::Retry),
        SCENARIO,
        || format!("release: {released:?}"),
    )?;
    let again = claim(store, SCENARIO, WORKER_A, &kind, at(now, 40), None)
        .await?
        .ok_or_else(|| JobStoreConformanceError {
            scenario: SCENARIO,
            detail: "a released job was not claimable".to_owned(),
        })?;
    ensure(again.attempts == 1, SCENARIO, || {
        format!("a shutdown release used up an attempt: {}", again.attempts)
    })?;
    let late = store
        .complete(&lease, at(now, 40))
        .await
        .map_err(|error| failure(SCENARIO, &error))?;
    ensure(!late, SCENARIO, || {
        "a released lease completed the next claim of the same worker".to_owned()
    })
}

async fn key_limit_holds_back_a_full_key(
    store: &impl JobStore,
    now: Timestamp,
) -> Result<(), JobStoreConformanceError> {
    const SCENARIO: &str = "key limit";
    let kind = job_type("key");
    let key = format!("{kind}-peer");
    let one = NonZeroU32::MIN;
    enqueue(
        store,
        SCENARIO,
        job(&kind, at(now, -2), 3).concurrency_key(&key),
    )
    .await?;
    enqueue(
        store,
        SCENARIO,
        job(&kind, at(now, -1), 3).concurrency_key(&key),
    )
    .await?;
    let free = enqueue(store, SCENARIO, job(&kind, now, 3)).await?;
    claim(store, SCENARIO, WORKER_A, &kind, now, Some(one)).await?;
    let next = claim(store, SCENARIO, WORKER_A, &kind, now, Some(one)).await?;
    ensure(
        next.as_ref().map(|job| job.id) == Some(free),
        SCENARIO,
        || format!("expected the job without a key, claimed {next:?}"),
    )?;
    let blocked = claim(store, SCENARIO, WORKER_A, &kind, now, Some(one)).await?;
    ensure(blocked.is_none(), SCENARIO, || {
        "a full key was claimed again".to_owned()
    })
}

fn job_type(name: &str) -> String {
    format!("conformance-{name}-{}", Uuid::new_v4().simple())
}

fn job(kind: &str, created_at: Timestamp, max_attempts: u32) -> NewJob {
    let mut job = NewJob::new(kind, json!({ "kind": kind }), max_attempts).run_after(created_at);
    job.created_at = created_at;
    job
}

fn at(now: Timestamp, seconds: i64) -> Timestamp {
    now.saturating_add(SignedDuration::from_secs(seconds))
        .unwrap_or(now)
}

fn whole_second(now: Timestamp) -> Timestamp {
    Timestamp::from_second(now.as_second()).unwrap_or(now)
}

async fn enqueue(
    store: &impl JobStore,
    scenario: &'static str,
    job: NewJob,
) -> Result<Uuid, JobStoreConformanceError> {
    let outcome = store
        .enqueue(job)
        .await
        .map_err(|error| failure(scenario, &error))?;
    ensure(
        outcome.created && outcome.job.status == JobStatus::Pending,
        scenario,
        || "enqueue did not create a pending row".to_owned(),
    )?;
    Ok(outcome.job.id)
}

async fn claim(
    store: &impl JobStore,
    scenario: &'static str,
    worker: &str,
    kind: &str,
    now: Timestamp,
    max_per_key: Option<NonZeroU32>,
) -> Result<Option<baukit_jobs::Job>, JobStoreConformanceError> {
    store
        .claim_with_key_limit(worker, &[kind], now, LEASE, max_per_key)
        .await
        .map_err(|error| failure(scenario, &error))
}

async fn claimed(
    store: &impl JobStore,
    scenario: &'static str,
    worker: &str,
    kind: &str,
    now: Timestamp,
) -> Result<JobLease, JobStoreConformanceError> {
    let job = claim(store, scenario, worker, kind, now, None)
        .await?
        .ok_or_else(|| JobStoreConformanceError {
            scenario,
            detail: "no job was claimable".to_owned(),
        })?;
    Ok(JobLease::of(&job, worker))
}

async fn queue_depth(
    store: &impl JobStore,
    scenario: &'static str,
    kind: &str,
) -> Result<QueueDepth, JobStoreConformanceError> {
    store
        .queue_depth(&[kind])
        .await
        .map_err(|error| failure(scenario, &error))
}

fn ensure(
    holds: bool,
    scenario: &'static str,
    detail: impl FnOnce() -> String,
) -> Result<(), JobStoreConformanceError> {
    if holds {
        Ok(())
    } else {
        Err(JobStoreConformanceError {
            scenario,
            detail: detail(),
        })
    }
}

fn failure(scenario: &'static str, error: &baukit_jobs::StoreError) -> JobStoreConformanceError {
    JobStoreConformanceError {
        scenario,
        detail: format!("store error: {error}"),
    }
}
