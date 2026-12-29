use std::{
    collections::VecDeque,
    fmt,
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FailureDisposition, Job, JobHandler, JobLease, JobStatus, JobStore,
    NewJob, QueueDepth, ReleaseReason, StoreError, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use baukit_telemetry::testing::TraceCapture;
use jiff::Timestamp;
use serde_json::{Map, Value};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::route_observability::span_attribute;

const RUN_BUDGET: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);
const DRAIN: Duration = Duration::from_secs(2);
const SINGLE_ATTEMPT: u32 = 1;

/// Job kinds that ran without a `job` span, or a run that did not finish.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub struct JobsTracedError {
    /// One entry per untraced kind or failed run.
    pub violations: Vec<String>,
}

impl fmt::Display for JobsTracedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "job tracing failed:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

/// Runs one job of every kind `handler` registers and checks its `job` span.
///
/// `capture` must be installed on the current thread, with a current-thread
/// Tokio runtime. The helper enqueues one single-attempt job per entry of
/// `handler.job_types()` into an in-memory store, with the payload `payloads`
/// names for that kind or an empty object, and runs a [`WorkerRunner`] until
/// every job has settled. A handler error still counts as a run: the check is
/// that the runner traced the attempt. Each kind then needs a `job {kind}`
/// span with its `job_kind` attribute. Returns the checked kinds.
///
/// # Errors
///
/// Returns one violation per kind without a span, or one when the handler
/// registers no kinds, the runner fails, or the jobs do not settle in time.
pub async fn check_jobs_traced<H: JobHandler>(
    handler: Arc<H>,
    payloads: &[(&str, Value)],
    capture: &TraceCapture,
) -> Result<Vec<String>, JobsTracedError> {
    let kinds = handler.job_types();
    if kinds.is_empty() {
        return Err(violation("the handler registers no job kinds"));
    }
    let store = Arc::new(OneShotStore::default());
    for kind in kinds {
        let payload = payloads
            .iter()
            .find(|(name, _)| name == kind)
            .map_or_else(|| Value::Object(Map::new()), |(_, payload)| payload.clone());
        store.push(NewJob::new(*kind, payload, SINGLE_ATTEMPT));
    }
    run(Arc::clone(&store), handler).await?;
    let spans = capture.finished_spans();
    let violations: Vec<String> = kinds
        .iter()
        .filter(|kind| {
            let name = format!("job {kind}");
            !spans.iter().any(|span| {
                span.name == name && span_attribute(span, "job_kind").as_deref() == Some(**kind)
            })
        })
        .map(|kind| format!("{kind}: no `job {kind}` span with `job_kind` was exported"))
        .collect();
    if violations.is_empty() {
        Ok(kinds.iter().map(|kind| (*kind).to_owned()).collect())
    } else {
        Err(JobsTracedError { violations })
    }
}

/// Panics with every violation [`check_jobs_traced`] finds and returns the
/// checked kinds otherwise.
pub async fn assert_jobs_traced<H: JobHandler>(
    handler: Arc<H>,
    payloads: &[(&str, Value)],
    capture: &TraceCapture,
) -> Vec<String> {
    match check_jobs_traced(handler, payloads, capture).await {
        Ok(kinds) => kinds,
        Err(error) => panic!("{error}"),
    }
}

fn violation(message: impl Into<String>) -> JobsTracedError {
    JobsTracedError {
        violations: vec![message.into()],
    }
}

async fn run<H: JobHandler>(
    store: Arc<OneShotStore>,
    handler: Arc<H>,
) -> Result<(), JobsTracedError> {
    let config = WorkerConfig {
        worker_id: "jobs-traced".to_owned(),
        poll_interval: POLL,
        idle_poll_max: POLL,
        job_timeout: RUN_BUDGET,
        ..WorkerConfig::default()
    };
    let runner = WorkerRunner::new(Arc::clone(&store), handler, config)
        .map_err(|error| violation(format!("the runner rejected the handler: {error}")))?;
    let shutdown = ShutdownToken::new(DRAIN);
    let task = tokio::spawn(runner.run(shutdown.clone()));
    let settled = tokio::time::timeout(RUN_BUDGET, store.settled()).await;
    shutdown.trigger();
    let finished = task
        .await
        .map_err(|error| violation(format!("the runner task failed: {error}")))?;
    finished.map_err(|error| violation(format!("the runner failed: {error}")))?;
    settled.map_err(|_| violation(format!("the jobs did not settle within {RUN_BUDGET:?}")))
}

/// Holds each job until one worker claims it and records any outcome.
#[derive(Default)]
struct OneShotStore {
    pending: Mutex<VecDeque<Job>>,
    running: Mutex<usize>,
    changed: Notify,
}

impl OneShotStore {
    fn push(&self, job: NewJob) {
        lock(&self.pending).push_back(Job {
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
            trace_context: Some(job.trace_context),
            created_at: job.created_at,
            updated_at: job.created_at,
        });
    }

    fn settle(&self) {
        let mut running = lock(&self.running);
        *running = running.saturating_sub(1);
        drop(running);
        self.changed.notify_one();
    }

    fn is_settled(&self) -> bool {
        lock(&self.pending).is_empty() && *lock(&self.running) == 0
    }

    async fn settled(&self) {
        while !self.is_settled() {
            let _ = tokio::time::timeout(POLL, self.changed.notified()).await;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl JobStore for OneShotStore {
    async fn enqueue(&self, job: NewJob) -> Result<EnqueueOutcome, StoreError> {
        Err(StoreError::InvalidInput(format!(
            "the jobs-traced check does not accept follow-up job `{}`",
            job.job_type
        )))
    }

    async fn claim_with_key_limit<'a>(
        &'a self,
        worker_id: &'a str,
        job_types: &'a [&'a str],
        now: Timestamp,
        _lease_for: Duration,
        _max_per_key: Option<NonZeroU32>,
    ) -> Result<Option<ClaimedJob>, StoreError> {
        let mut pending = lock(&self.pending);
        let Some(position) = pending
            .iter()
            .position(|job| job_types.contains(&job.job_type.as_str()))
        else {
            return Ok(None);
        };
        let Some(mut job) = pending.remove(position) else {
            return Ok(None);
        };
        drop(pending);
        *lock(&self.running) += 1;
        job.status = JobStatus::Running;
        job.attempts += 1;
        job.locked_by = Some(worker_id.to_owned());
        job.updated_at = now;
        Ok(Some(job))
    }

    async fn complete<'a>(
        &'a self,
        _lease: &'a JobLease,
        _now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.settle();
        Ok(true)
    }

    async fn record_failure<'a>(
        &'a self,
        _lease: &'a JobLease,
        _retryable: bool,
        _retry_at: Timestamp,
        _error: &'a str,
        _now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.settle();
        Ok(Some(FailureDisposition::Failed))
    }

    async fn cancellation_requested(&self, _job_id: Uuid) -> Result<bool, StoreError> {
        Ok(false)
    }

    async fn request_cancellation(
        &self,
        _job_id: Uuid,
        _now: Timestamp,
    ) -> Result<bool, StoreError> {
        Ok(false)
    }

    async fn cancel<'a>(
        &'a self,
        _lease: &'a JobLease,
        _now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.settle();
        Ok(true)
    }

    async fn heartbeat<'a>(
        &'a self,
        _lease: &'a JobLease,
        _lease_for: Duration,
        _now: Timestamp,
    ) -> Result<bool, StoreError> {
        Ok(true)
    }

    async fn release<'a>(
        &'a self,
        _lease: &'a JobLease,
        _run_after: Timestamp,
        _reason: ReleaseReason,
        _now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.settle();
        Ok(Some(FailureDisposition::Failed))
    }

    async fn oldest_pending_age<'a>(
        &'a self,
        _job_types: &'a [&'a str],
        _now: Timestamp,
    ) -> Result<Duration, StoreError> {
        Ok(Duration::ZERO)
    }

    async fn queue_depth<'a>(
        &'a self,
        _job_types: &'a [&'a str],
    ) -> Result<QueueDepth, StoreError> {
        let pending = u64::try_from(lock(&self.pending).len()).unwrap_or(u64::MAX);
        let running = u64::try_from(*lock(&self.running)).unwrap_or(u64::MAX);
        Ok(QueueDepth {
            pending,
            running,
            failed: 0,
        })
    }

    async fn ready(&self) -> Result<(), StoreError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use baukit_jobs::{JobCancellation, JobError};
    use serde_json::json;

    use super::*;

    struct Handler;

    impl JobHandler for Handler {
        fn job_types(&self) -> &'static [&'static str] {
            &["item.created", "retention.purge"]
        }

        async fn handle(
            &self,
            job: &ClaimedJob,
            _cancellation: JobCancellation,
        ) -> Result<(), JobError> {
            if job.payload.get("fail").is_some() {
                return Err(JobError::permanent("refused_by_the_test"));
            }
            Ok(())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn every_kind_the_runner_ran_passes_even_when_the_handler_fails() {
        let capture = TraceCapture::install();
        let payloads = [("retention.purge", json!({"fail": true}))];
        let checked = check_jobs_traced(Arc::new(Handler), &payloads, &capture).await;
        assert_eq!(
            checked,
            Ok(vec![
                "item.created".to_owned(),
                "retention.purge".to_owned()
            ])
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn runs_that_leave_no_span_name_every_kind() {
        let capture = TraceCapture::install();
        let untraced =
            tracing::subscriber::set_default(tracing::subscriber::NoSubscriber::default());
        let checked = check_jobs_traced(Arc::new(Handler), &[], &capture).await;
        drop(untraced);
        assert_eq!(
            checked.err().map(|error| error.violations),
            Some(vec![
                "item.created: no `job item.created` span with `job_kind` was exported".to_owned(),
                "retention.purge: no `job retention.purge` span with `job_kind` was exported"
                    .to_owned(),
            ])
        );
    }
}
