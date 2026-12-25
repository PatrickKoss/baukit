//! What happens when the arithmetic of a job overflows. The case runs in a child process, because
//! the panic hook, the recorder and the subscriber are process-wide.

use std::{error::Error, process::Command, sync::Arc, time::Duration};

use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobStatus, JobStore as _, MemoryJobStore,
    NewJob, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use baukit_telemetry::{
    DeploymentEnvironment, LogFormat, ProcessKind, ServiceIdentity, TelemetryBuilder,
};
use serde_json::{Value, json};
use uuid::Uuid;

const CHILD_PROCESS: &str = "BAUKIT_TEST_JOBS_OVERFLOW_CHILD";
const TEST: &str = "overflow::an_overflow_fails_the_job_and_the_next_job_runs";
const THIS_FILE: &str = "tests/overflow.rs";
const PRICE_JOB: &str = "price.job";
const WAIT_LIMIT: Duration = Duration::from_secs(20);

struct Prices;

impl JobHandler for Prices {
    fn job_types(&self) -> &'static [&'static str] {
        &[PRICE_JOB]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        _cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        let quantity: i64 = serde_json::from_value(job.payload["quantity"].clone())
            .map_err(|_| JobError::permanent("no quantity"))?;
        let cents = quantity * 100;
        if cents > 0 {
            Ok(())
        } else {
            Err(JobError::permanent("wrong price"))
        }
    }
}

#[tokio::test]
async fn an_overflow_fails_the_job_and_the_next_job_runs() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(CHILD_PROCESS).is_some() {
        return work().await;
    }
    let output = Command::new(std::env::current_exe()?)
        .env(CHILD_PROCESS, "1")
        .args(["--exact", TEST, "--quiet", "--nocapture"])
        .output()?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?;
    assert!(output.status.success(), "{stdout}\n{stderr}");
    let panics: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["target"] == "baukit::panic")
        .collect();
    assert_eq!(panics.len(), 1, "{stdout}");
    assert!(
        panics[0]["code.filepath"]
            .as_str()
            .is_some_and(|file| file.ends_with(THIS_FILE)),
        "{panics:?}"
    );
    Ok(())
}

async fn work() -> Result<(), Box<dyn Error>> {
    let identity = ServiceIdentity::new(
        "shop",
        ProcessKind::Worker,
        "1.4.2",
        "a1b2c3d",
        DeploymentEnvironment::Testing,
    );
    let telemetry = TelemetryBuilder::new(identity)
        .log_format(LogFormat::Json)
        .filter("info")
        .sdk_disabled(true)
        .init()?;
    let store = Arc::new(MemoryJobStore::new());
    let shutdown = ShutdownToken::new(WAIT_LIMIT);
    let config = WorkerConfig {
        poll_interval: Duration::from_millis(5),
        idle_poll_max: Duration::from_millis(5),
        ..WorkerConfig::default()
    };
    let runner = WorkerRunner::new(Arc::clone(&store), Arc::new(Prices), config)?;
    let worker = tokio::spawn(runner.run(shutdown.clone()));

    assert_eq!(end_of(&store, i64::MAX).await?, JobStatus::Failed);
    assert_eq!(end_of(&store, 2).await?, JobStatus::Succeeded);
    shutdown.trigger();
    worker.await??;

    let metrics = telemetry.prometheus_handle().render();
    let samples: Vec<&str> = metrics
        .lines()
        .filter(|line| line.starts_with("panics_total"))
        .collect();
    assert_eq!(samples.len(), 1, "{samples:?}");
    assert!(samples[0].contains(THIS_FILE), "{samples:?}");
    assert!(samples[0].ends_with(" 1"), "{samples:?}");
    Ok(())
}

async fn end_of(store: &MemoryJobStore, quantity: i64) -> Result<JobStatus, Box<dyn Error>> {
    let job = NewJob::new(PRICE_JOB, json!({ "quantity": quantity }), 1);
    let id = store.enqueue(job).await?.job.id;
    let ended = tokio::time::timeout(WAIT_LIMIT, async {
        loop {
            if let Some(status) = ended_status(store, id) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    Ok(ended.await?)
}

fn ended_status(store: &MemoryJobStore, id: Uuid) -> Option<JobStatus> {
    store
        .jobs()
        .into_iter()
        .find(|job| job.id == id)
        .map(|job| job.status)
        .filter(|status| matches!(status, JobStatus::Failed | JobStatus::Succeeded))
}
