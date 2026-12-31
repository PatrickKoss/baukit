use std::{pin::pin, sync::Arc, time::Duration};

use baukit_core::clock::Clock;
use baukit_resilience::Backoff;
use baukit_runtime::{Panicked, catch_panic};
use baukit_telemetry::TraceContext;
use jiff::{SignedDuration, Timestamp};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::{either::Either, sync::CancellationToken};
use tracing::{Instrument as _, Span, field::Empty};
use uuid::Uuid;

use crate::{
    ClaimedJob, FailureDisposition, JobError, JobLease, JobStore, RecurringJob, ReleaseReason,
    RunnerError, StoreError,
    failure_log::{DEFERRAL_LIMIT_REACHED, FailedAttempt},
    metrics::{self, Outcome},
};

use super::{JobCancellation, JobHandler, SharedJitter, WorkerConfig};

const HEARTBEATS_PER_LEASE: u32 = 3;
const TIMED_OUT: &str = "job_timed_out";
const DEFERRAL_OUT_OF_RANGE: &str = "deferral_out_of_range";
const PANICKED_LAST_ERROR: &str = "panicked";

/// Shared state every attempt of one runner needs.
pub(super) struct AttemptContext<H, S, C> {
    pub(super) clock: C,
    pub(super) store: Arc<S>,
    pub(super) handler: Arc<H>,
    pub(super) job_types: &'static [&'static str],
    pub(super) config: WorkerConfig,
    /// Cancelled when drain begins, by shutdown or by a handler error that
    /// stops the worker; parent of every attempt's cancellation.
    pub(super) drain: CancellationToken,
    /// Cancelled when the drain budget is spent; attempts still running release.
    pub(super) release_now: CancellationToken,
    pub(super) jitter: SharedJitter,
    /// Recurring job types whose next slot the runner enqueues after a terminal failure.
    pub(super) recurring: Vec<RecurringJob>,
}

enum AttemptResult {
    Handled(Result<(), JobError>),
    TimedOut,
    Cancelled,
    LeaseLost,
    Interrupted,
    Panicked,
}

enum Unsettled {
    LeaseLost,
    Store(StoreError),
    Panicked,
    Fatal(RunnerError),
}

impl From<StoreError> for Unsettled {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Runs one claimed job inside its `job {kind}` span, a new trace root linked
/// to the enqueuing span, with the enqueuing request id back in scope.
pub(super) fn process_claimed_job<H: JobHandler, S: JobStore, C: Clock>(
    context: Arc<AttemptContext<H, S, C>>,
    job: ClaimedJob,
) -> impl Future<Output = Result<(), RunnerError>> {
    let trace_context = job.trace_context.clone().unwrap_or_default();
    let span = job_span(&job, &trace_context);
    let attempt = process_in_span(context, job).instrument(span);
    match trace_context.request_id {
        Some(request_id) => Either::Left(baukit_telemetry::scope_request_id(request_id, attempt)),
        None => Either::Right(attempt),
    }
}

fn job_span(job: &ClaimedJob, trace_context: &TraceContext) -> Span {
    let span = tracing::info_span!(
        parent: None,
        "job",
        otel.name = %format!("job {}", job.job_type),
        job_kind = %job.job_type,
        job_id = %job.id,
        job_attempt = job.attempts,
        request_id = Empty,
    );
    if let Some(request_id) = &trace_context.request_id {
        span.record("request_id", request_id.as_str());
    }
    trace_context.link(&span);
    span
}

async fn process_in_span<H: JobHandler, S: JobStore, C: Clock>(
    context: Arc<AttemptContext<H, S, C>>,
    job: ClaimedJob,
) -> Result<(), RunnerError> {
    let started = Instant::now();
    let cancellation = JobCancellation::new(attempt_lease(context.as_ref(), &job), &context.drain);
    let result = {
        let attempt = pin!(run_attempt(&context, &job, &cancellation));
        catch_panic(attempt).await
    };
    let result = result.unwrap_or_else(|Panicked| {
        cancellation.cancel();
        tracing::error!(job_id = %job.id, job_kind = %job.job_type, job_attempt = job.attempts, "job handler panicked");
        AttemptResult::Panicked
    });
    let stops_worker =
        matches!(&result, AttemptResult::Handled(Err(error)) if error.stops_worker());
    let settled = if cancellation.was_completed_in_transaction() {
        Ok(Outcome::Success)
    } else {
        catch_panic(pin!(settle_attempt(&context, &job, result)))
            .await
            .unwrap_or(Err(Unsettled::Panicked))
    };
    if stops_worker {
        context.drain.cancel();
    }
    match settled {
        Ok(outcome) => {
            metrics::record(&job.job_type, context.job_types, outcome, started.elapsed());
            Ok(())
        }
        Err(Unsettled::LeaseLost) => {
            tracing::warn!(job_id = %job.id, job_kind = %job.job_type, "worker lost the job lease before recording its outcome");
            metrics::record_lease_expired(context.config.queue);
            Ok(())
        }
        Err(Unsettled::Store(error)) => {
            tracing::error!(job_id = %job.id, job_kind = %job.job_type, %error, "job outcome was not recorded; the lease expires and the job is reclaimed");
            Ok(())
        }
        Err(Unsettled::Panicked) => {
            tracing::error!(job_id = %job.id, job_kind = %job.job_type, "recording the job outcome panicked; an outcome that is not recorded leaves the job to be reclaimed after its lease");
            Ok(())
        }
        Err(Unsettled::Fatal(error)) => Err(error),
    }
}

async fn run_attempt<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
    cancellation: &JobCancellation,
) -> AttemptResult {
    let config = &context.config;
    let store = context.store.as_ref();
    let future = context.handler.handle(job, cancellation.clone());
    tokio::pin!(future);
    let timeout = tokio::time::sleep(config.job_timeout);
    tokio::pin!(timeout);
    let cancellation_poll = async {
        if context.handler.finishes_despite_cancellation(&job.job_type) {
            std::future::pending::<()>().await;
        }
        wait_for_cancellation(store, job.id, config.cancellation_poll_interval).await;
    };
    tokio::pin!(cancellation_poll);
    let lease = renew_lease_until_lost(
        store,
        &context.clock,
        cancellation.lease(),
        config.lease_duration,
        lease_deadline(&context.clock, job, config.lease_duration),
    );
    tokio::pin!(lease);

    let result = tokio::select! {
        result = &mut future => {
            if result.is_err() {
                cancellation.cancel();
            }
            return AttemptResult::Handled(result);
        }
        () = &mut timeout => AttemptResult::TimedOut,
        () = &mut cancellation_poll => AttemptResult::Cancelled,
        () = &mut lease => AttemptResult::LeaseLost,
        () = context.release_now.cancelled() => AttemptResult::Interrupted,
    };
    cancellation.cancel();
    result
}

async fn settle_attempt<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
    result: AttemptResult,
) -> Result<Outcome, Unsettled> {
    let store = context.store.as_ref();
    let lease = attempt_lease(context, job);
    match result {
        AttemptResult::Cancelled => {
            if store.cancel(&lease, context.clock.now()).await? {
                Ok(Outcome::Cancelled)
            } else {
                success_unless_lost(store, &lease).await
            }
        }
        AttemptResult::LeaseLost => success_unless_lost(store, &lease).await,
        AttemptResult::Interrupted => release_for_shutdown(context, job).await,
        AttemptResult::TimedOut => {
            record_failure(context, job, &JobError::retryable(TIMED_OUT)).await
        }
        AttemptResult::Panicked => {
            record_failure(context, job, &JobError::retryable(PANICKED_LAST_ERROR)).await
        }
        AttemptResult::Handled(Ok(())) => {
            let now = context.clock.now();
            if store.complete(&lease, now).await? {
                return Ok(Outcome::Success);
            }
            cancel_after_lost_transition(context, job, now).await
        }
        AttemptResult::Handled(Err(error)) => {
            if let Some(delay) = error.deferral() {
                return defer(context, job, delay).await;
            }
            if error.is_retryable() && !error.stops_worker() && context.drain.is_cancelled() {
                return release_for_shutdown(context, job).await;
            }
            record_failure(context, job, &error).await
        }
    }
}

async fn release_for_shutdown<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
) -> Result<Outcome, Unsettled> {
    let now = context.clock.now();
    let released = context
        .store
        .release(
            &attempt_lease(context, job),
            now,
            ReleaseReason::Shutdown,
            now,
        )
        .await?;
    disposition_outcome(context, job, released, now).await
}

async fn defer<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
    delay: Duration,
) -> Result<Outcome, Unsettled> {
    let now = context.clock.now();
    let Ok(run_after) = add_duration(now, delay) else {
        let error = JobError::retryable(DEFERRAL_OUT_OF_RANGE);
        return record_failure(context, job, &error).await;
    };
    metrics::record_deferral(&job.job_type, context.job_types);
    let reason = if job.deferrals >= context.config.max_deferrals {
        ReleaseReason::DeferredPastCap
    } else {
        ReleaseReason::Deferred
    };
    let released = context
        .store
        .release(&attempt_lease(context, job), run_after, reason, now)
        .await?;
    if reason.consumes_attempt() {
        log_failed_attempt(job, released, DEFERRAL_LIMIT_REACHED, delay);
    }
    disposition_outcome(context, job, released, now).await
}

async fn record_failure<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
    error: &JobError,
) -> Result<Outcome, Unsettled> {
    let now = context.clock.now();
    let delay = error.retry_after().map_or_else(
        || {
            context
                .jitter
                .delay(&retry_backoff(&context.config), retry_index(job.attempts))
        },
        |after| after.min(context.config.retry_max),
    );
    let retry_at = add_duration(now, delay).map_err(Unsettled::Fatal)?;
    let last_error = error.to_string();
    let disposition = context
        .store
        .record_failure(
            &attempt_lease(context, job),
            error.is_retryable(),
            retry_at,
            &last_error,
            now,
        )
        .await?;
    log_failed_attempt(job, disposition, &last_error, delay);
    disposition_outcome(context, job, disposition, now).await
}

fn log_failed_attempt(
    job: &ClaimedJob,
    disposition: Option<FailureDisposition>,
    last_error: &str,
    delay: Duration,
) {
    let failed = FailedAttempt {
        job_id: job.id,
        job_kind: &job.job_type,
        attempt: i64::from(job.attempts),
        max_attempts: i64::from(job.max_attempts),
        error: last_error,
    };
    match disposition {
        Some(FailureDisposition::Retry) => failed.log_retry(delay),
        Some(FailureDisposition::Failed) => failed.log_final(),
        None => {}
    }
}

async fn disposition_outcome<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
    disposition: Option<FailureDisposition>,
    now: Timestamp,
) -> Result<Outcome, Unsettled> {
    match disposition {
        Some(FailureDisposition::Retry) => Ok(Outcome::Retry),
        Some(FailureDisposition::Failed) => {
            schedule_next_slot(context, job).await;
            Ok(Outcome::Failure)
        }
        None => cancel_after_lost_transition(context, job, now).await,
    }
}

/// A transition that matched no lease is a cancellation when one was requested,
/// and a success when the attempt had completed the job already. Otherwise
/// another worker owns the job.
async fn cancel_after_lost_transition<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
    now: Timestamp,
) -> Result<Outcome, Unsettled> {
    let store = context.store.as_ref();
    let lease = attempt_lease(context, job);
    if store.cancellation_requested(job.id).await? && store.cancel(&lease, now).await? {
        Ok(Outcome::Cancelled)
    } else {
        success_unless_lost(store, &lease).await
    }
}

/// The completion of a dropped handler can commit after the worker stopped waiting for it.
async fn success_unless_lost(
    store: &impl JobStore,
    lease: &JobLease,
) -> Result<Outcome, Unsettled> {
    match store.completed_by(lease).await {
        Ok(true) => Ok(Outcome::Success),
        Ok(false) => Err(Unsettled::LeaseLost),
        Err(error) => {
            tracing::warn!(job_id = %lease.job_id, %error, "could not check whether the attempt completed its job");
            Err(Unsettled::LeaseLost)
        }
    }
}

async fn wait_for_cancellation(store: &impl JobStore, job_id: Uuid, poll_interval: Duration) {
    let mut interval = tokio::time::interval(poll_interval);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    interval.tick().await;
    loop {
        interval.tick().await;
        match store.cancellation_requested(job_id).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => tracing::warn!(%job_id, %error, "cancellation poll failed"),
        }
    }
}

/// Local instant at which the claim's lease expires, at most one full lease from now.
pub(super) fn lease_deadline(
    clock: &impl Clock,
    job: &ClaimedJob,
    lease_duration: Duration,
) -> Instant {
    Instant::now() + remaining_lease(clock, job, lease_duration)
}

fn remaining_lease(clock: &impl Clock, job: &ClaimedJob, lease_duration: Duration) -> Duration {
    job.locked_until
        .map_or(lease_duration, |until| {
            Duration::try_from(until.duration_since(clock.now())).unwrap_or(Duration::ZERO)
        })
        .min(lease_duration)
}

/// Whether an attempt started now renews its lease before it expires. If not,
/// [`renew_lease_until_lost`] would drop the handler at the expiry.
pub(super) fn lease_outlasts_first_renewal(
    clock: &impl Clock,
    job: &ClaimedJob,
    lease_duration: Duration,
) -> bool {
    remaining_lease(clock, job, lease_duration) > lease_duration / HEARTBEATS_PER_LEASE
}

/// Returns once the store reports the lease gone or no renewal succeeded before it expired.
async fn renew_lease_until_lost(
    store: &impl JobStore,
    clock: &impl Clock,
    lease: &JobLease,
    lease_duration: Duration,
    mut expires_at: Instant,
) {
    let job_id = lease.job_id;
    let mut interval = tokio::time::interval(lease_duration / HEARTBEATS_PER_LEASE);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    interval.tick().await;
    loop {
        let renewal = async {
            interval.tick().await;
            let sent_at = Instant::now();
            let renewed = store.heartbeat(lease, lease_duration, clock.now()).await;
            (sent_at, renewed)
        };
        match tokio::time::timeout_at(expires_at, renewal).await {
            Ok((sent_at, Ok(true))) => expires_at = sent_at + lease_duration,
            Ok((_, Ok(false))) | Err(_) => return,
            Ok((_, Err(error))) => tracing::warn!(%job_id, %error, "lease heartbeat failed"),
        }
    }
}

fn attempt_lease<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
) -> JobLease {
    JobLease::of(job, context.config.worker_id.as_str())
}

/// Keeps a recurring chain alive when one slot fails for good. The slot's
/// idempotency key makes a concurrent enqueue of the same slot harmless.
async fn schedule_next_slot<H: JobHandler, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
) {
    let Some(recurring) = context
        .recurring
        .iter()
        .find(|recurring| recurring.job_type() == job.job_type)
    else {
        return;
    };
    let next = match recurring.next_job(job, context.clock.now()) {
        Ok(next) => next,
        Err(error) => {
            tracing::error!(job_id = %job.id, job_kind = %job.job_type, %error, "failed recurring slot has no next slot");
            return;
        }
    };
    if let Err(error) = context.store.enqueue(next).await {
        tracing::error!(job_id = %job.id, job_kind = %job.job_type, %error, "next recurring slot was not enqueued; the runner tries again at the next queue sample");
    }
}

pub(super) const fn retry_backoff(config: &WorkerConfig) -> Backoff {
    Backoff::new(config.retry_initial, config.retry_max)
}

/// Zero-based retry index for a job that has used `attempts` claims.
pub(super) const fn retry_index(attempts: u32) -> u32 {
    attempts.saturating_sub(1)
}

#[cfg(test)]
pub(super) fn retry_delay(config: &WorkerConfig, attempts: u32, fraction: f64) -> Duration {
    retry_backoff(config).delay(retry_index(attempts), fraction)
}

fn add_duration(timestamp: Timestamp, duration: Duration) -> Result<Timestamp, RunnerError> {
    let duration = SignedDuration::try_from(duration)
        .map_err(|_| RunnerError::InvalidConfig("retry delay is out of range".to_owned()))?;
    timestamp
        .checked_add(duration)
        .map_err(|_| RunnerError::InvalidConfig("retry deadline is out of range".to_owned()))
}
