use baukit_telemetry::testing::TraceCapture;
use serde_json::Value;

use super::*;
use crate::MemoryJobStore;

const WAIT: Duration = Duration::from_secs(5);
const JOB_KIND: &str = "test.job";
const FAILED: &str = "job failed";
const RETRIED: &str = "job attempt failed, the job runs again";
const NAMED_PERSON: &str = "no account for Ada Lovelace <ada@example.org>";
const RETRY_DELAY: Duration = Duration::from_millis(20);

/// Answers every attempt the way the payload names.
struct ScriptedHandler;

impl JobHandler for ScriptedHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &[JOB_KIND]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        match job.payload["step"].as_str().expect("a step") {
            "refuse" => Err(JobError::permanent("provider_revoked")),
            "retry" => Err(JobError::retryable_after("provider_busy", RETRY_DELAY)),
            "name a person" => Err(JobError::permanent(NAMED_PERSON)),
            "defer" => Err(JobError::deferred("circuit_open", Duration::ZERO)),
            "panic" => panic!("{NAMED_PERSON}"),
            "hang" => std::future::pending().await,
            "stop with the worker" => {
                cancellation.cancelled().await;
                Err(JobError::retryable("stopped"))
            }
            _ => Ok(()),
        }
    }
}

struct Worker {
    store: Arc<MemoryJobStore>,
    shutdown: ShutdownToken,
    task: tokio::task::JoinHandle<Result<(), RunnerError>>,
}

impl Worker {
    fn start(config: WorkerConfig) -> Self {
        let store = Arc::new(MemoryJobStore::new());
        let shutdown = ShutdownToken::new(Duration::from_secs(1));
        let runner = WorkerRunner::new(Arc::clone(&store), Arc::new(ScriptedHandler), config)
            .expect("valid runner");
        let task = tokio::spawn(runner.run(shutdown.clone()));
        Self {
            store,
            shutdown,
            task,
        }
    }

    async fn enqueue(&self, step: &str, max_attempts: u32) -> Uuid {
        let job = NewJob::new(JOB_KIND, json!({ "step": step }), max_attempts);
        self.store.enqueue(job).await.expect("enqueued").job.id
    }

    async fn job_with_status(&self, id: Uuid, status: JobStatus) -> Job {
        tokio::time::timeout(WAIT, async {
            loop {
                let job = self.store.jobs().into_iter().find(|job| job.id == id);
                let job = job.expect("the job exists");
                if job.status == status {
                    return job;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the job reaches the status")
    }

    async fn stop(self) {
        self.shutdown.trigger();
        self.task.await.expect("runner task").expect("clean stop");
    }
}

fn lines_about_failures(capture: &TraceCapture) -> Vec<Value> {
    let mut lines = capture.log_lines();
    lines.retain(|line| line["message"] == FAILED || line["message"] == RETRIED);
    lines
}

fn assert_failed(line: &Value, id: Uuid, attempt: u32, max_attempts: u32, code: &str) {
    assert_eq!(line["message"], FAILED);
    assert_eq!(line["level"], "WARN");
    assert_attempt(line, id, attempt, max_attempts, code);
    assert!(line.get("retry_in_ms").is_none(), "{line}");
}

fn assert_retried(line: &Value, id: Uuid, attempt: u32, max_attempts: u32, code: &str) {
    assert_eq!(line["message"], RETRIED);
    assert_eq!(line["level"], "INFO");
    assert_attempt(line, id, attempt, max_attempts, code);
    assert!(line["retry_in_ms"].is_number(), "{line}");
}

fn assert_attempt(line: &Value, id: Uuid, attempt: u32, max_attempts: u32, code: &str) {
    assert_eq!(line["job_kind"], JOB_KIND);
    assert_eq!(line["job_id"], id.to_string());
    assert_eq!(line["job_attempt"], attempt);
    assert_eq!(line["job_max_attempts"], max_attempts);
    assert_eq!(line["error_code"], code);
}

async fn lines_of_a_failing_job(
    step: &str,
    max_attempts: u32,
    config: WorkerConfig,
) -> (Job, Vec<Value>, Vec<Value>) {
    let capture = TraceCapture::install();
    let worker = Worker::start(config);
    let id = worker.enqueue(step, max_attempts).await;
    let job = worker.job_with_status(id, JobStatus::Failed).await;
    worker.stop().await;
    (job, lines_about_failures(&capture), capture.log_lines())
}

#[tokio::test]
async fn a_permanent_failure_writes_one_warning() {
    let (job, lines, _) = lines_of_a_failing_job("refuse", 3, test_config()).await;

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_failed(&lines[0], job.id, 1, 3, "provider_revoked");
}

#[tokio::test]
async fn each_retry_writes_its_delay_and_the_last_attempt_a_warning() {
    let (job, lines, _) = lines_of_a_failing_job("retry", 3, test_config()).await;

    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_retried(&lines[0], job.id, 1, 3, "provider_busy");
    assert_eq!(lines[0]["retry_in_ms"], 20);
    assert_retried(&lines[1], job.id, 2, 3, "provider_busy");
    assert_failed(&lines[2], job.id, 3, 3, "provider_busy");
}

#[tokio::test]
async fn a_timeout_has_a_code() {
    let config = WorkerConfig {
        job_timeout: Duration::from_millis(10),
        ..test_config()
    };
    let (job, lines, _) = lines_of_a_failing_job("hang", 1, config).await;

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_failed(&lines[0], job.id, 1, 1, "job_timed_out");
    assert_eq!(job.last_error.as_deref(), Some("job_timed_out"));
}

#[tokio::test]
async fn a_panic_has_a_code_and_its_text_stays_out_of_the_log() {
    let (job, lines, all) = lines_of_a_failing_job("panic", 2, test_config()).await;

    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_retried(&lines[0], job.id, 1, 2, "panicked");
    assert_failed(&lines[1], job.id, 2, 2, "panicked");
    assert_names_nobody(&all);
}

#[tokio::test]
async fn a_text_that_is_no_code_stays_in_last_error() {
    let (job, lines, all) = lines_of_a_failing_job("name a person", 1, test_config()).await;

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_failed(&lines[0], job.id, 1, 1, "unclassified");
    assert_names_nobody(&all);
    assert_eq!(job.last_error.as_deref(), Some(NAMED_PERSON));
}

fn assert_names_nobody(lines: &[Value]) {
    for part in ["Lovelace", "ada@", "example.org", "no account"] {
        let found = lines.iter().find(|line| line.to_string().contains(part));
        assert!(found.is_none(), "`{part}` in {found:?}");
    }
}

#[tokio::test]
async fn only_a_deferral_that_costs_an_attempt_writes_a_line() {
    let config = WorkerConfig {
        max_deferrals: 2,
        ..test_config()
    };
    let (job, lines, _) = lines_of_a_failing_job("defer", 2, config).await;

    assert_eq!(job.deferrals, 2, "only the free ones count");
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_retried(&lines[0], job.id, 1, 2, "deferral_limit_reached");
    assert_failed(&lines[1], job.id, 2, 2, "deferral_limit_reached");
    assert_eq!(job.last_error.as_deref(), Some("deferral_limit_reached"));
}

#[tokio::test]
async fn success_cancellation_and_a_release_at_shutdown_write_nothing() {
    let capture = TraceCapture::install();
    let worker = Worker::start(WorkerConfig {
        concurrency: 2,
        ..test_config()
    });
    let succeeded = worker.enqueue("succeed", 1).await;
    worker
        .job_with_status(succeeded, JobStatus::Succeeded)
        .await;
    let cancelled = worker.enqueue("hang", 1).await;
    worker.job_with_status(cancelled, JobStatus::Running).await;
    let requested = worker
        .store
        .request_cancellation(cancelled, Timestamp::now());
    assert!(requested.await.expect("requested"));
    worker
        .job_with_status(cancelled, JobStatus::Cancelled)
        .await;
    let released = worker.enqueue("stop with the worker", 1).await;
    worker.job_with_status(released, JobStatus::Running).await;
    let store = Arc::clone(&worker.store);
    worker.stop().await;

    let released = store.jobs().into_iter().find(|job| job.id == released);
    assert_eq!(released.expect("the job").status, JobStatus::Pending);
    assert_eq!(lines_about_failures(&capture), Vec::<Value>::new());
}

#[tokio::test]
async fn a_burst_writes_one_line_per_job() {
    let capture = TraceCapture::install();
    let worker = Worker::start(WorkerConfig {
        concurrency: 8,
        ..test_config()
    });
    let mut jobs = Vec::new();
    for _ in 0..40 {
        jobs.push(worker.enqueue("refuse", 3).await.to_string());
    }
    for id in &jobs {
        let id = id.parse().expect("an id");
        worker.job_with_status(id, JobStatus::Failed).await;
    }
    worker.stop().await;

    let mut logged: Vec<_> = lines_about_failures(&capture)
        .iter()
        .map(|line| line["job_id"].as_str().expect("an id").to_owned())
        .collect();
    logged.sort();
    jobs.sort();
    assert_eq!(logged, jobs);
}

#[tokio::test]
async fn a_failed_claim_logs_its_cause_once_and_no_value_of_a_row() {
    let value = "a private note";
    let capture = TraceCapture::install();
    let store = Arc::new(FakeStore::with_jobs(0));
    let failure = baukit_test::rejected_value_error(value);
    *lock(&store.next_claim_error) = Some(StoreError::Database(failure));
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let runner = WorkerRunner::new(Arc::clone(&store), Arc::new(PendingHandler), test_config())
        .expect("valid runner");
    let task = tokio::spawn(runner.run(shutdown.clone()));

    tokio::time::timeout(WAIT, async {
        while lock(&store.claimed_job_types).is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the worker claims again");
    shutdown.trigger();
    task.await.expect("runner task").expect("clean stop");

    baukit_test::assert_failure_logged_once(&capture, value);
}
