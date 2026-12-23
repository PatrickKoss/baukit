use baukit_telemetry::testing::TraceCapture;

use super::*;
use crate::{FixedUtcInterval, JobFailureReason, MemoryJobStore, RecurringJob};

const WAIT: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: u32 = 2;
const PANIC_LOG: &str = "job handler panicked";
const SECRET: &str = "ada@example.org";

const PANIC_BEFORE_THE_FUTURE: &str = "panic before the future";
const PANIC_IN_THE_FUTURE: &str = "panic in the future";
const PANIC_WITHOUT_TEXT: &str = "panic without text";
const PANIC_WHILE_DECODING: &str = "panic while decoding";
const PANIC_WHEN_CANCELLED: &str = "panic when cancelled";
const PANIC_WHEN_DROPPED: &str = "panic when dropped";
const PANIC_IN_THE_CANCELLATION_HOOK: &str = "panic in the cancellation hook";
const COMPLETE_THEN_PANIC: &str = "complete then panic";
const STOP_WHEN_CANCELLED: &str = "stop when cancelled";
const WAIT_FOR_RELEASE: &str = "wait for release";
const DEFER_PAST_THE_LAST_TIMESTAMP: &str = "defer past the last timestamp";
const SUCCEED: &str = "succeed";

const HOOK_JOB: &str = "hook.job";
const RECURRING_JOB: &str = "recurring.job";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Default)]
struct PanickingHandler {
    release: Notify,
    child_work: Mutex<Vec<JobCancellation>>,
}

struct PanicOnDrop;

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        panic!("{SECRET}");
    }
}

impl JobHandler for PanickingHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &["test.job", HOOK_JOB, RECURRING_JOB]
    }

    fn finishes_despite_cancellation(&self, job_type: &str) -> bool {
        assert_ne!(job_type, HOOK_JOB, "{SECRET}");
        false
    }

    fn handle<'a>(
        &'a self,
        job: &'a ClaimedJob,
        cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send {
        lock(&self.child_work).push(cancellation.clone());
        let step = job.payload["step"].as_str().expect("a step");
        assert_ne!(step, PANIC_BEFORE_THE_FUTURE, "{SECRET}");
        async move {
            tokio::task::yield_now().await;
            match step {
                PANIC_IN_THE_FUTURE => panic!("{SECRET}"),
                PANIC_WITHOUT_TEXT => std::panic::panic_any(7_u8),
                PANIC_WHILE_DECODING => {
                    let _count: u64 =
                        serde_json::from_value(job.payload["missing"].clone()).expect(SECRET);
                }
                PANIC_WHEN_CANCELLED => {
                    cancellation.cancelled().await;
                    panic!("{SECRET}");
                }
                PANIC_WHEN_DROPPED => {
                    let _guard = PanicOnDrop;
                    std::future::pending::<()>().await;
                }
                PANIC_IN_THE_CANCELLATION_HOOK => std::future::pending().await,
                COMPLETE_THEN_PANIC => {
                    cancellation.mark_completed_in_transaction();
                    panic!("{SECRET}");
                }
                STOP_WHEN_CANCELLED => {
                    cancellation.cancelled().await;
                    return Err(JobError::retryable("stopped by shutdown"));
                }
                DEFER_PAST_THE_LAST_TIMESTAMP => {
                    return Err(JobError::deferred("provider paused", Duration::MAX));
                }
                WAIT_FOR_RELEASE => self.release.notified().await,
                _ => {}
            }
            Ok(())
        }
    }
}

struct Worker {
    store: Arc<MemoryJobStore>,
    handler: Arc<PanickingHandler>,
    shutdown: ShutdownToken,
    task: tokio::task::JoinHandle<Result<(), RunnerError>>,
}

impl Worker {
    fn start() -> Self {
        let store = Arc::new(MemoryJobStore::new());
        let handler = Arc::new(PanickingHandler::default());
        let shutdown = ShutdownToken::new(Duration::from_secs(1));
        let runner = WorkerRunner::new(
            Arc::clone(&store),
            Arc::clone(&handler),
            WorkerConfig {
                concurrency: 8,
                retry_max: Duration::from_millis(5),
                ..test_config()
            },
        )
        .expect("valid runner");
        let task = tokio::spawn(runner.run(shutdown.clone()));
        Self {
            store,
            handler,
            shutdown,
            task,
        }
    }

    async fn enqueue(&self, step: &str) -> Uuid {
        self.enqueue_as("test.job", step).await
    }

    async fn enqueue_as(&self, job_type: &str, step: &str) -> Uuid {
        let job = NewJob::new(job_type, json!({ "step": step }), MAX_ATTEMPTS);
        self.store.enqueue(job).await.expect("enqueued").job.id
    }

    fn job(&self, id: Uuid) -> Job {
        self.store
            .jobs()
            .into_iter()
            .find(|job| job.id == id)
            .expect("the job exists")
    }

    async fn job_with_status(&self, id: Uuid, status: JobStatus) -> Job {
        tokio::time::timeout(WAIT, async {
            while self.job(id).status != status {
                assert!(!self.task.is_finished(), "the worker stopped");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the job reaches the status");
        self.job(id)
    }

    async fn stop(self) {
        self.shutdown.trigger();
        self.task
            .await
            .expect("runner task")
            .expect("a panicking job does not end the worker");
    }
}

fn assert_failed_by_panics(job: &Job) {
    assert_eq!(job.attempts, MAX_ATTEMPTS);
    assert_eq!(job.last_error.as_deref(), Some("panicked"));
    assert_eq!(
        job.failure_reason,
        Some(JobFailureReason::AttemptsExhausted)
    );
    assert_eq!(job.locked_by, None);
}

#[tokio::test]
async fn panicking_jobs_use_up_their_attempts_while_the_worker_runs_the_others() {
    let worker = Worker::start();
    let running = worker.enqueue(WAIT_FOR_RELEASE).await;
    worker.job_with_status(running, JobStatus::Running).await;
    let mut panicking = Vec::new();
    for step in [
        PANIC_BEFORE_THE_FUTURE,
        PANIC_IN_THE_FUTURE,
        PANIC_WITHOUT_TEXT,
        PANIC_WHILE_DECODING,
    ] {
        panicking.push(worker.enqueue(step).await);
    }
    panicking.push(
        worker
            .enqueue_as(HOOK_JOB, PANIC_IN_THE_CANCELLATION_HOOK)
            .await,
    );

    for id in panicking {
        assert_failed_by_panics(&worker.job_with_status(id, JobStatus::Failed).await);
    }
    assert_eq!(worker.job(running).attempts, 1);
    worker.handler.release.notify_one();
    worker.job_with_status(running, JobStatus::Succeeded).await;
    let later = worker.enqueue(SUCCEED).await;
    worker.job_with_status(later, JobStatus::Succeeded).await;
    worker.stop().await;
}

#[tokio::test]
async fn a_panic_after_a_cancellation_request_ends_the_job_as_cancelled() {
    let worker = Worker::start();
    let job = worker.enqueue(PANIC_WHEN_DROPPED).await;
    worker.job_with_status(job, JobStatus::Running).await;

    let requested = worker.store.request_cancellation(job, Timestamp::now());
    assert!(requested.await.expect("requested"));

    let job = worker.job_with_status(job, JobStatus::Cancelled).await;
    assert_eq!(job.attempts, 1);
    worker.stop().await;
}

#[tokio::test]
async fn a_panic_during_shutdown_counts_as_an_attempt_and_the_drain_goes_on() {
    let worker = Worker::start();
    let panicking = worker.enqueue(PANIC_WHEN_CANCELLED).await;
    let dropped = worker.enqueue(PANIC_WHEN_DROPPED).await;
    let stopping = worker.enqueue(STOP_WHEN_CANCELLED).await;
    for id in [panicking, dropped, stopping] {
        worker.job_with_status(id, JobStatus::Running).await;
    }
    while lock(&worker.handler.child_work).len() < 3 {
        tokio::task::yield_now().await;
    }

    let store = Arc::clone(&worker.store);
    worker.stop().await;

    let outcome = |id| {
        let job = store.jobs().into_iter().find(|job| job.id == id);
        job.map(|job| (job.status, job.attempts, job.last_error))
    };
    let panicked = Some((JobStatus::Pending, 1, Some("panicked".to_owned())));
    assert_eq!(outcome(panicking), panicked);
    assert_eq!(outcome(dropped), panicked);
    assert_eq!(outcome(stopping), Some((JobStatus::Pending, 0, None)));
}

#[tokio::test]
async fn a_panicked_attempt_cancels_its_child_work_and_logs_no_panic_text() {
    let capture = TraceCapture::install();
    let worker = Worker::start();
    let id = worker.enqueue(PANIC_IN_THE_FUTURE).await;
    worker.job_with_status(id, JobStatus::Failed).await;

    assert!(
        lock(&worker.handler.child_work)
            .iter()
            .all(JobCancellation::is_cancelled)
    );
    worker.stop().await;

    let lines = capture.log_lines();
    let logged: Vec<_> = lines
        .iter()
        .filter(|line| line["message"] == PANIC_LOG)
        .collect();
    assert_eq!(logged.len(), 2, "one line per attempt: {lines:?}");
    assert!(logged.iter().all(|line| line["job_id"] == id.to_string()));
    assert!(lines.iter().all(|line| !line.to_string().contains(SECRET)));
}

#[tokio::test]
async fn panicked_attempts_count_as_retry_and_failure() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let metrics = recorder.handle();
    let _guard = baukit_telemetry::metrics::set_default_local_recorder(&recorder);
    let worker = Worker::start();
    let id = worker.enqueue(PANIC_IN_THE_FUTURE).await;
    worker.job_with_status(id, JobStatus::Failed).await;
    worker.stop().await;

    let rendered = metrics.render();
    for sample in [
        "worker_job_runs_total{job_kind=\"test.job\",outcome=\"retry\"} 1",
        "worker_job_runs_total{job_kind=\"test.job\",outcome=\"failure\"} 1",
        "worker_lease_expired_total{queue=\"test\"} 0",
    ] {
        assert!(rendered.contains(sample), "{sample} in {rendered}");
    }
}

#[tokio::test]
async fn a_panic_after_the_job_completed_in_its_transaction_records_no_failure() {
    let store = Arc::new(FakeStore::with_jobs(0));
    let job = Job {
        payload: json!({ "step": COMPLETE_THEN_PANIC }),
        ..fake_job(0)
    };
    let handler = Arc::new(PanickingHandler::default());
    process_claimed_job(
        attempt_context(Arc::clone(&store), handler, test_config()),
        job,
    )
    .await
    .expect("the attempt ends");

    assert_eq!(store.retried.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_panic_while_the_outcome_is_recorded_leaves_the_worker_running() {
    let store = Arc::new(FakeStore::with_jobs(2));
    store.panic_on_complete.store(true, Ordering::SeqCst);
    let handler = Arc::new(BlockingHandler::default());
    handler.release.notify_one();
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let runner = WorkerRunner::new(Arc::clone(&store), Arc::clone(&handler), test_config())
        .expect("valid runner");
    let task = tokio::spawn(runner.run(shutdown.clone()));

    tokio::time::timeout(WAIT, async {
        while store.completed.load(Ordering::SeqCst) == 0 {
            handler.release.notify_one();
            assert!(!task.is_finished(), "the worker stopped");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the second job completes");
    shutdown.trigger();
    task.await.expect("runner task").expect("clean shutdown");
    assert!(!store.panic_on_complete.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_panic_while_claiming_ends_the_worker() {
    let store = Arc::new(FakeStore::with_jobs(1));
    store.panic_on_claim.store(true, Ordering::SeqCst);
    let runner =
        WorkerRunner::new(store, Arc::new(PendingHandler), test_config()).expect("valid runner");

    let ended = tokio::time::timeout(WAIT, runner.run(ShutdownToken::new(WAIT)))
        .await
        .expect("the worker ends");

    assert!(matches!(ended, Err(RunnerError::Task(error)) if error.is_panic()));
}

#[tokio::test]
async fn a_recurring_slot_failed_by_panics_enqueues_the_next_slot() {
    let interval = FixedUtcInterval::new(DAY).expect("interval");
    let recurring = RecurringJob::new(RECURRING_JOB, interval, MAX_ATTEMPTS);
    let slot = interval.slot_at(Timestamp::now()).expect("slot");
    let store = Arc::new(MemoryJobStore::new());
    let first = store.enqueue(recurring.job_for(slot)).await;
    let first = first.expect("enqueued").job.id;
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let runner = WorkerRunner::new(
        Arc::clone(&store),
        Arc::new(PanickingHandler::default()),
        test_config(),
    )
    .expect("valid runner")
    .with_recurring(recurring)
    .expect("declared type");
    let task = tokio::spawn(runner.run(shutdown.clone()));

    tokio::time::timeout(WAIT, async {
        while store.jobs().len() < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("next slot enqueued");
    shutdown.trigger();
    task.await.expect("runner task").expect("clean shutdown");

    let jobs = store.jobs();
    let (failed, next): (Vec<_>, Vec<_>) = jobs.iter().partition(|job| job.id == first);
    assert_failed_by_panics(failed[0]);
    assert_eq!(next[0].status, JobStatus::Pending);
}

#[tokio::test]
async fn a_deferral_past_the_last_timestamp_fails_the_job_and_not_the_worker() {
    let worker = Worker::start();
    let deferred = worker.enqueue(DEFER_PAST_THE_LAST_TIMESTAMP).await;
    let next = worker.enqueue(SUCCEED).await;

    worker.job_with_status(next, JobStatus::Succeeded).await;
    let job = worker.job_with_status(deferred, JobStatus::Failed).await;

    assert_eq!(job.attempts, MAX_ATTEMPTS);
    assert_eq!(
        job.last_error.as_deref(),
        Some("deferral delay is out of range")
    );
    worker.stop().await;
}
