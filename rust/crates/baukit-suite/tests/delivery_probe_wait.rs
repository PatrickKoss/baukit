//! A job that starts shortly before a probe is due stays in the queue.
use std::{error::Error, sync::Arc, time::Duration};

use baukit_jobs::{
    JobLease, JobStatus, JobStore as _, MemoryJobStore, NewJob, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use baukit_suite::adapters::jobs::SuiteJobHandler;
use baukit_suite::domain::{
    DeliveryAction, DeliveryHealth, EncryptedPayload, LinkRole, LinkStatus, RewardMode,
    SUITE_CIRCUIT_FAILURES, SUITE_EVENTS_DELIVER_JOB_TYPE, SUITE_PROBE_RESULT_WAIT,
    SuiteDeliverJobV1, SuiteEvent, SuiteLink, SuiteRevokeJobV1, delivery_preflight,
};
use baukit_suite::ports::{DeliveryLease, SuiteCleanupOutcome, SuiteStoreError};
use baukit_suite::services::{SuiteDeliveryRunner, SuiteServiceError};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const TEST_LIMIT: Duration = Duration::from_secs(10);
const UNTIL_THE_PROBE: SignedDuration = SignedDuration::from_millis(300);

/// Delivers to a peer that is back as soon as the link lets a delivery through.
struct PeerIsBack {
    link: SuiteLink,
    jobs: MemoryJobStore,
}

impl SuiteDeliveryRunner for PeerIsBack {
    async fn deliver(
        &self,
        _: SuiteDeliverJobV1,
        now: Timestamp,
        lease: &DeliveryLease,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        if let Some(action) = delivery_preflight(Some(&self.link), now) {
            return Ok(action);
        }
        let lease = JobLease::new(lease.job_id, lease.worker_id.clone(), lease.attempt);
        self.jobs
            .complete(&lease, now)
            .await
            .map_err(|error| SuiteStoreError::Storage(error.to_string()))?;
        Ok(DeliveryAction::Delivered)
    }

    async fn revoke(
        &self,
        _: SuiteRevokeJobV1,
        _: Timestamp,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        Ok(DeliveryAction::Delivered)
    }

    async fn withhold(&self, _: &DeliveryLease, _: Timestamp) -> Result<(), SuiteServiceError> {
        Ok(())
    }

    async fn cleanup(&self, _: Timestamp) -> Result<SuiteCleanupOutcome, SuiteServiceError> {
        Ok(SuiteCleanupOutcome::default())
    }
}

fn disabled_link(next_probe_at: Option<Timestamp>) -> SuiteLink {
    let now = Timestamp::now();
    SuiteLink {
        id: Uuid::now_v7(),
        user_id: Uuid::now_v7(),
        peer_app: "beta".into(),
        role: LinkRole::Initiator,
        remote_link_id: Uuid::now_v7(),
        remote_subject: "remote".into(),
        remote_display_name: None,
        suite_subject: None,
        status: LinkStatus::Active,
        secret: EncryptedPayload {
            ciphertext: vec![1],
            nonce: vec![2],
            ring: "suite".into(),
            key_version: 1,
            record_id: Uuid::nil(),
        },
        sends: Vec::new(),
        receives: Vec::new(),
        share_xp: true,
        reward_mode: RewardMode::Native,
        delivery_health: DeliveryHealth::Disabled,
        consecutive_failures: SUITE_CIRCUIT_FAILURES,
        next_probe_at,
        failed_probes: 0,
        last_delivery_at: None,
        last_failure_at: None,
        last_failure_code: None,
        last_received_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
    }
}

/// Runs one delivery job with a single attempt until it ends.
async fn run_one_delivery(
    link: SuiteLink,
) -> Result<(JobStatus, u32, Option<String>), Box<dyn Error>> {
    let jobs = MemoryJobStore::new();
    let event = SuiteEvent::connection_test(Uuid::now_v7(), Timestamp::now());
    let payload = SuiteDeliverJobV1::new(link.id, event.envelope("remote", "alpha"), false);
    jobs.enqueue(NewJob::new(
        SUITE_EVENTS_DELIVER_JOB_TYPE,
        json!(payload),
        1,
    ))
    .await?;
    let runner = PeerIsBack {
        link,
        jobs: jobs.clone(),
    };
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let worker = WorkerRunner::new(
        Arc::new(jobs.clone()),
        Arc::new(SuiteJobHandler::new(Arc::new(runner))),
        WorkerConfig {
            queue: "suite-events",
            poll_interval: Duration::from_millis(5),
            ..WorkerConfig::default()
        },
    )?;
    let task = tokio::spawn(worker.run(shutdown.clone()));
    let ended = tokio::time::timeout(TEST_LIMIT, async {
        loop {
            let job = jobs.jobs().into_iter().next();
            match job {
                Some(job) if matches!(job.status, JobStatus::Succeeded | JobStatus::Failed) => {
                    return job;
                }
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await;
    shutdown.trigger();
    task.await??;
    let job = ended?;
    Ok((job.status, job.attempts, job.last_error))
}

#[tokio::test]
async fn a_job_waits_for_a_probe_that_is_due_soon_and_keeps_its_only_attempt() -> TestResult {
    let due = Timestamp::now() + UNTIL_THE_PROBE;

    let (status, attempts, _) = run_one_delivery(disabled_link(Some(due))).await?;

    assert_eq!((status, attempts), (JobStatus::Succeeded, 1));
    assert!(Timestamp::now() >= due);
    Ok(())
}

#[tokio::test]
async fn a_job_for_a_disabled_link_without_a_probe_soon_fails() -> TestResult {
    let far = Timestamp::now()
        + SignedDuration::try_from(SUITE_PROBE_RESULT_WAIT)?
        + SignedDuration::from_mins(1);
    for next_probe_at in [None, Some(far)] {
        let (status, _, error) = run_one_delivery(disabled_link(next_probe_at)).await?;
        assert_eq!(status, JobStatus::Failed);
        assert_eq!(error.as_deref(), Some("suite_link_disabled"));
    }
    Ok(())
}
