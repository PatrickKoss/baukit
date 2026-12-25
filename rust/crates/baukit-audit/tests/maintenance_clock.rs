use std::{error::Error, time::Duration};

use baukit_audit::{
    AuditChain, AuditEvent, AuditLog, AuditMaintenanceJob, LoginMethod, MAINTENANCE_JOB_TYPE,
    MemoryAuditLog, Outcome, RetentionPolicy, SubjectRef, TenantId,
};
use baukit_core::clock::Clock as _;
use baukit_jobs::{JobCancellation, JobHandler, JobLease, JobStore, MemoryJobStore};
use baukit_test::SimClock;
use uuid::Uuid;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const LEASE: Duration = Duration::from_secs(60);

fn login() -> AuditEvent {
    AuditEvent::Login {
        subject: SubjectRef::from_uuid(Uuid::new_v4()),
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    }
}

async fn run_slot(
    job: &AuditMaintenanceJob<MemoryAuditLog, MemoryJobStore, SimClock>,
    store: &MemoryJobStore,
    clock: SimClock,
) -> Result<(), Box<dyn Error>> {
    let claimed = store
        .claim("worker", &[MAINTENANCE_JOB_TYPE], clock.now(), LEASE)
        .await?
        .ok_or("no maintenance slot was due")?;
    job.handle(
        &claimed,
        JobCancellation::detached(JobLease::of(&claimed, "worker")),
    )
    .await
    .map_err(|error| format!("{error:?}"))?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn retention_removes_entries_only_once_the_job_clock_passes_the_horizon()
-> Result<(), Box<dyn Error>> {
    let clock = SimClock::from_seed(21);
    let log = MemoryAuditLog::new();
    let store = MemoryJobStore::new();
    let tenant = TenantId::new("tenant-a")?;
    for _ in 0..3 {
        log.append(&tenant, &login(), clock.now()).await?;
    }
    let job = AuditMaintenanceJob::new(log.clone(), store.clone(), RetentionPolicy::default())?
        .with_clock(clock);
    job.enqueue_initial(clock.now()).await?;

    tokio::time::advance(DAY).await;
    run_slot(&job, &store, clock).await?;
    let kept = log.entries(&tenant, AuditChain::Main, 0, 100).await?.len();
    assert_eq!(kept, 3);

    tokio::time::advance(DAY * 400).await;
    run_slot(&job, &store, clock).await?;
    let after_horizon = log.entries(&tenant, AuditChain::Main, 0, 100).await?.len();
    assert!(
        after_horizon < kept,
        "{after_horizon} entries left of {kept}"
    );
    Ok(())
}
