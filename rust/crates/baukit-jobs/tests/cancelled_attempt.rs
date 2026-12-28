#![cfg(test)]
//! A cancellation request that arrives while an attempt runs, and the attempt then does not succeed.

use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_core::clock::Clock as _;
use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobStatus, JobStore, MemoryJobStore, NewJob,
    PostgresJobStore, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use baukit_telemetry::metrics::set_default_local_recorder;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error>;

const KIND: &str = "cancelled.attempt";
const MAX_ATTEMPTS: u32 = 3;
const POLL: Duration = Duration::from_millis(10);
const JOB_TIMEOUT: Duration = Duration::from_millis(500);
/// Longer than the test, so the attempt ends before the runner's own poll sees the request.
const NEVER_POLLED: Duration = Duration::from_hours(1);
const WAIT: Duration = Duration::from_secs(20);

/// How the first attempt ends after the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Retryable,
    RetryableAfter,
    Permanent,
    TimedOut,
    Deferred,
    /// The generated worker: it returns a retryable error once the runner drains.
    StoppedByShutdown,
}

struct EndsAfterRequest<S> {
    store: Arc<S>,
    end: End,
    shutdown: ShutdownToken,
}

impl<S: JobStore> JobHandler for EndsAfterRequest<S> {
    fn job_types(&self) -> &'static [&'static str] {
        &[KIND]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        if job.attempts > 1 || job.deferrals > 0 {
            return Ok(());
        }
        let requested = self
            .store
            .request_cancellation(job.id, baukit_core::clock::SystemClock.now())
            .await;
        assert!(matches!(requested, Ok(true)), "{requested:?}");
        match self.end {
            End::Retryable => Err(JobError::retryable("provider is down")),
            End::RetryableAfter => Err(JobError::retryable_after("provider is busy", POLL)),
            End::Permanent => Err(JobError::permanent("payload is invalid")),
            End::TimedOut => std::future::pending().await,
            End::Deferred => Err(JobError::deferred("not yet", POLL)),
            End::StoppedByShutdown => {
                self.shutdown.trigger();
                cancellation.cancelled().await;
                Err(JobError::retryable("demo job was cancelled"))
            }
        }
    }
}

/// Reads one row's status, attempts and last error.
trait Rows {
    async fn row(&self, id: Uuid) -> Result<(String, i32, Option<String>), TestError>;
}

impl Rows for MemoryJobStore {
    async fn row(&self, id: Uuid) -> Result<(String, i32, Option<String>), TestError> {
        let job = self.jobs().into_iter().find(|job| job.id == id);
        let job = job.ok_or("the job has no row")?;
        let status = match job.status {
            JobStatus::Pending => "pending",
            JobStatus::Running => "running",
            JobStatus::Succeeded => "succeeded",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
        };
        Ok((
            status.to_owned(),
            i32::try_from(job.attempts)?,
            job.last_error,
        ))
    }
}

impl Rows for PgPool {
    async fn row(&self, id: Uuid) -> Result<(String, i32, Option<String>), TestError> {
        Ok(
            sqlx::query_as("SELECT status, attempts, last_error FROM job_outbox WHERE id = $1")
                .bind(id)
                .fetch_one(self)
                .await?,
        )
    }
}

fn runs(snapshotter: &Snapshotter) -> Vec<(String, u64)> {
    let mut runs = Vec::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        let key = key.key();
        if key.name() != "worker_job_runs_total" {
            continue;
        }
        let outcome = key.labels().find(|label| label.key() == "outcome");
        if let (Some(outcome), DebugValue::Counter(count @ 1..)) = (outcome, value) {
            runs.push((outcome.value().to_owned(), count));
        }
    }
    runs
}

async fn assert_end<S: JobStore + 'static>(
    store: S,
    rows: &impl Rows,
    end: End,
    max_attempts: u32,
) -> Result<(), TestError> {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _recorder = set_default_local_recorder(&recorder);
    let store = Arc::new(store);
    let job = store
        .enqueue(NewJob::new(KIND, json!({}), max_attempts))
        .await?
        .job;
    let shutdown = ShutdownToken::new(Duration::from_secs(5));
    let handler = Arc::new(EndsAfterRequest {
        store: Arc::clone(&store),
        end,
        shutdown: shutdown.clone(),
    });
    let config = WorkerConfig {
        poll_interval: POLL,
        idle_poll_max: POLL,
        retry_initial: POLL,
        retry_max: POLL,
        job_timeout: JOB_TIMEOUT,
        cancellation_poll_interval: NEVER_POLLED,
        ..WorkerConfig::default()
    };
    let worker = tokio::spawn(WorkerRunner::new(store, handler, config)?.run(shutdown.clone()));
    let settled = async {
        loop {
            let worker_ended = worker.is_finished();
            let row = rows.row(job.id).await?;
            let ended = !matches!(row.0.as_str(), "pending" | "running");
            if ended || worker_ended {
                return Ok::<_, TestError>(row);
            }
            tokio::time::sleep(POLL).await;
        }
    };
    let row = tokio::time::timeout(WAIT, settled).await??;
    shutdown.trigger();
    worker.await??;

    let (status, outcome, error) = if end == End::Permanent {
        ("failed", "failure", Some("payload is invalid".to_owned()))
    } else {
        ("cancelled", "cancelled", None)
    };
    let context = format!("{end:?} on attempt 1 of {max_attempts}");
    assert_eq!(row, (status.to_owned(), 1, error), "{context}");
    assert_eq!(
        runs(&snapshotter),
        [(outcome.to_owned(), 1)],
        "{context}: worker_job_runs_total"
    );
    Ok(())
}

const ENDS: [End; 6] = [
    End::Retryable,
    End::RetryableAfter,
    End::Permanent,
    End::TimedOut,
    End::Deferred,
    End::StoppedByShutdown,
];

#[tokio::test]
async fn memory_attempt_that_fails_after_a_cancellation_request_does_not_run_again()
-> Result<(), TestError> {
    for end in ENDS {
        for max_attempts in [MAX_ATTEMPTS, 1] {
            let store = MemoryJobStore::new();
            assert_end(store.clone(), &store, end, max_attempts).await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_attempt_that_fails_after_a_cancellation_request_does_not_run_again()
-> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for end in ENDS {
        for max_attempts in [MAX_ATTEMPTS, 1] {
            assert_end(
                PostgresJobStore::new(pool.clone()),
                &pool,
                end,
                max_attempts,
            )
            .await?;
        }
    }
    pool.close().await;
    Ok(())
}
