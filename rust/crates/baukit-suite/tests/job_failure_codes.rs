//! The job runner logs every suite error code as it is.
use std::{collections::BTreeSet, error::Error, sync::Arc, time::Duration};

use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobStatus, JobStore as _, MemoryJobStore,
    NewJob, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use baukit_suite::SUITE_ERROR_CODES;
use baukit_telemetry::testing::TraceCapture;
use serde_json::json;

const KIND: &str = "suite.code";
const TEST_LIMIT: Duration = Duration::from_secs(10);

struct FailsWithTheCodeOfItsPayload;

impl JobHandler for FailsWithTheCodeOfItsPayload {
    fn job_types(&self) -> &'static [&'static str] {
        &[KIND]
    }

    async fn handle(&self, job: &ClaimedJob, _: JobCancellation) -> Result<(), JobError> {
        let code = job.payload["code"].as_str().unwrap_or_default();
        Err(JobError::permanent(code))
    }
}

#[tokio::test]
async fn the_log_names_every_suite_error_code() -> Result<(), Box<dyn Error>> {
    let capture = TraceCapture::install();
    let store = Arc::new(MemoryJobStore::new());
    for code in SUITE_ERROR_CODES {
        let job = NewJob::new(KIND, json!({ "code": code }), 1);
        store.enqueue(job).await?;
    }
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let worker = WorkerRunner::new(
        Arc::clone(&store),
        Arc::new(FailsWithTheCodeOfItsPayload),
        WorkerConfig {
            queue: "suite-codes",
            poll_interval: Duration::from_millis(5),
            ..WorkerConfig::default()
        },
    )?;
    let task = tokio::spawn(worker.run(shutdown.clone()));
    tokio::time::timeout(TEST_LIMIT, async {
        while store
            .jobs()
            .iter()
            .any(|job| job.status != JobStatus::Failed)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    shutdown.trigger();
    task.await??;

    let logged: BTreeSet<String> = capture
        .log_lines()
        .iter()
        .filter(|line| line["message"] == "job failed")
        .filter_map(|line| line["error_code"].as_str().map(str::to_owned))
        .collect();
    let codes = SUITE_ERROR_CODES.iter().map(|code| (*code).to_owned());
    assert_eq!(logged, codes.collect());
    Ok(())
}
