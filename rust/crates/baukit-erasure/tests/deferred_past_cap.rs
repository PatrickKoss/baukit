#![cfg(test)]
//! An identity provider that stays unavailable past the deferral cap uses up the job's attempts.
//! The job and its operation then end failed, the failure metric counts it, and the operator's
//! requeue completes them.
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use baukit_audit::NoAuditEvents;
use baukit_erasure::{
    ErasureAudit, ErasureState, ErasureStore, IDENTITY_DELETE_JOB_TYPE, IdentityAccountDeleter,
    IdentityDeletionError, IdentityDeletionHandler, ProductErasure,
};
use baukit_jobs::{JobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};

use crate::operator_requeue::{
    DELETED, Erasure, MAX_ATTEMPTS, NoProduct, Operator, PROVIDER, SUBJECT, TestError, memory,
};
use crate::postgres_database::database;

const MAX_DEFERRALS: u32 = 2;
const RETRY_AFTER: Duration = Duration::from_millis(10);
const WAIT: Duration = Duration::from_secs(20);

/// A provider whose circuit never closes.
#[derive(Default)]
struct OpenCircuit(AtomicU32);

impl IdentityAccountDeleter for OpenCircuit {
    async fn delete_account(&self, _subject: &str) -> Result<(), IdentityDeletionError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(IdentityDeletionError::Unavailable {
            retry_after: RETRY_AFTER,
        })
    }
}

/// Runs the real worker until the operation leaves `pending`. Returns how often it asked.
async fn run_until_settled<S>(erasure: &Erasure<S>) -> Result<u32, TestError>
where
    S: ErasureStore + Operator + Clone,
{
    let provider = Arc::new(OpenCircuit::default());
    let runner = WorkerRunner::new(
        Arc::new(erasure.store.jobs()),
        Arc::new(IdentityDeletionHandler::new(
            erasure.store.clone(),
            PROVIDER.into(),
            Arc::clone(&provider),
        )),
        WorkerConfig {
            poll_interval: RETRY_AFTER,
            idle_poll_max: RETRY_AFTER,
            max_deferrals: MAX_DEFERRALS,
            ..WorkerConfig::default()
        },
    )?;
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let worker = tokio::spawn(runner.run(shutdown.clone()));
    let settled = tokio::time::timeout(WAIT, async {
        loop {
            let receipt = erasure.store.status(SUBJECT, erasure.operation_id).await?;
            let receipt = receipt.ok_or("the operation is gone")?;
            if receipt.status != ErasureState::Pending {
                return Ok::<_, TestError>(());
            }
            tokio::time::sleep(RETRY_AFTER).await;
        }
    })
    .await;
    shutdown.trigger();
    worker.await??;
    settled??;
    Ok(provider.0.load(Ordering::SeqCst))
}

fn failed_runs(snapshotter: &Snapshotter) -> u64 {
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| {
            let labels: Vec<_> = key
                .key()
                .labels()
                .map(|label| (label.key(), label.value()))
                .collect();
            key.key().name() == "worker_job_runs_total"
                && labels.contains(&("outcome", "failure"))
                && labels.contains(&("job_kind", IDENTITY_DELETE_JOB_TYPE))
        })
        .map(|(.., value)| match value {
            DebugValue::Counter(count) => count,
            DebugValue::Gauge(_) | DebugValue::Histogram(_) => 0,
        })
        .sum()
}

async fn assert_fails_visibly_and_restarts<S>(mut erasure: Erasure<S>) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);

    let asked = run_until_settled(&erasure).await?;

    assert_eq!(asked, MAX_DEFERRALS + MAX_ATTEMPTS);
    erasure.assert_state(ErasureState::Failed, false).await?;
    let depth = erasure
        .jobs
        .queue_depth(&[IDENTITY_DELETE_JOB_TYPE])
        .await?;
    assert_eq!((depth.pending, depth.running, depth.failed), (0, 0, 1));
    assert_eq!(failed_runs(&snapshotter), 1);

    erasure.provider.answers(DELETED);
    erasure.requeue().await?;
    assert_eq!(erasure.attempt().await?, (1, true));
    erasure.assert_state(ErasureState::Completed, true).await
}

#[tokio::test]
async fn memory_deferrals_past_the_cap_fail_the_erasure_visibly() -> Result<(), TestError> {
    let mut erasure = Erasure::pending(memory().await?).await?;
    let job = erasure.jobs.jobs().pop().ok_or("no identity job")?;
    erasure.job_id = job.id;
    assert_fails_visibly_and_restarts(erasure).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_deferrals_past_the_cap_fail_the_erasure_visibly() -> Result<(), TestError> {
    let (_container, pool, store) = database().await?;
    let mut erasure = Erasure::pending(store).await?;
    erasure.job_id = sqlx::query_scalar("SELECT id FROM job_outbox")
        .fetch_one(&pool)
        .await?;
    assert_fails_visibly_and_restarts(erasure).await
}
