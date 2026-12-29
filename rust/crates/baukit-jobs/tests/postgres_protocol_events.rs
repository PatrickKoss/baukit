#![cfg(test)]
//! Every JobLease step but a granted renewal exports one `baukit.protocol` span event whose
//! attributes are the step's enum states and counts, never a job or worker id.

use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore, ReleaseReason};
use baukit_telemetry::testing::TraceCapture;
use jiff::SignedDuration;
use serde_json::json;
use sqlx::PgPool;
use tracing::Instrument as _;

const LEASE: Duration = Duration::from_secs(30);

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn every_lease_step_exports_its_protocol_event() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    let capture = TraceCapture::install();

    lease_steps(&store)
        .instrument(tracing::info_span!("steps"))
        .await?;

    let expected = [
        event("api", "Enqueue", &[("attempt", "0")]),
        event("worker", "Claim", &[("attempt", "1")]),
        event("worker", "Complete", &[("owned", "true")]),
        event("worker", "Complete", &[("owned", "false")]),
        event("worker", "Extend", &[("owned", "false")]),
        event("api", "Enqueue", &[("attempt", "0")]),
        event("api", "RequestCancel", &[("count", "1")]),
        event("api", "Enqueue", &[("attempt", "0")]),
        event("worker", "Claim", &[("attempt", "1")]),
        event("worker", "Fail", &[("owned", "true"), ("retry", "true")]),
        event("worker", "Claim", &[("attempt", "2")]),
        event("worker", "Sweep", &[("count", "1")]),
        event("worker", "Cancel", &[("owned", "false")]),
        event("api", "Enqueue", &[("attempt", "0")]),
        event("worker", "Claim", &[("attempt", "1")]),
        event(
            "worker",
            "Release",
            &[("owned", "true"), ("consumed", "false")],
        ),
        event(
            "worker",
            "Release",
            &[("owned", "false"), ("consumed", "true")],
        ),
        event("worker", "Claim", &[("attempt", "1")]),
        event("worker", "Fail", &[("owned", "true"), ("retry", "false")]),
        event("api", "Requeue", &[("count", "1")]),
    ];
    assert_eq!(capture.protocol_events(), expected);

    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn lease_steps(store: &PostgresJobStore) -> Result<(), Box<dyn Error>> {
    let first = store
        .enqueue(NewJob::new("protocol.a", json!({}), 3))
        .await?
        .job;
    let now = first.run_after;
    let claimed = store.claim("worker-a", &["protocol.a"], now, LEASE).await?;
    assert_eq!(claimed.map(|job| job.id), Some(first.id));
    let lease = JobLease::new(first.id, "worker-a", 1);
    assert!(store.heartbeat(&lease, LEASE, now).await?);
    assert!(store.complete(&lease, now).await?);
    assert!(!store.complete(&lease, now).await?);
    assert!(!store.heartbeat(&lease, LEASE, now).await?);

    let pending = store
        .enqueue(NewJob::new("protocol.b", json!({}), 3))
        .await?
        .job;
    assert!(
        store
            .request_cancellation(pending.id, pending.run_after)
            .await?
    );

    let failing = store
        .enqueue(NewJob::new("protocol.c", json!({}), 2))
        .await?
        .job;
    let now = failing.run_after;
    let claimed = store
        .claim("worker-a", &["protocol.c"], now, Duration::from_secs(1))
        .await?;
    assert_eq!(claimed.map(|job| job.attempts), Some(1));
    let lease = JobLease::new(failing.id, "worker-a", 1);
    store.record_failure(&lease, true, now, "boom", now).await?;
    let claimed = store
        .claim("worker-a", &["protocol.c"], now, Duration::from_secs(1))
        .await?;
    assert_eq!(
        claimed.map(|job| (job.id, job.attempts)),
        Some((failing.id, 2))
    );
    let later = now.checked_add(SignedDuration::from_secs(60))?;
    store
        .claim("worker-b", &["protocol.c"], later, LEASE)
        .await?;
    assert!(
        !store
            .cancel(&JobLease::new(failing.id, "worker-a", 2), later)
            .await?
    );

    let deferred = store
        .enqueue(NewJob::new("protocol.d", json!({}), 3))
        .await?
        .job;
    let now = deferred.run_after;
    let claimed = store.claim("worker-a", &["protocol.d"], now, LEASE).await?;
    assert_eq!(claimed.map(|job| job.id), Some(deferred.id));
    let lease = JobLease::new(deferred.id, "worker-a", 1);
    for reason in [ReleaseReason::Deferred, ReleaseReason::DeferredPastCap] {
        store.release(&lease, now, reason, now).await?;
    }
    let claimed = store.claim("worker-a", &["protocol.d"], now, LEASE).await?;
    let lease = JobLease::of(&claimed.ok_or("no job to claim")?, "worker-a");
    let failed = store.record_failure(&lease, false, now, "failed", now);
    assert!(failed.await?.is_some());
    let requeued = store.requeue_failed("protocol.d", &[deferred.id]).await?;
    assert_eq!(requeued, [deferred.id]);
    Ok(())
}

fn event(node: &str, name: &str, otel: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut attributes = vec![
        ("protocol.event".to_owned(), name.to_owned()),
        ("protocol.model".to_owned(), "JobLease".to_owned()),
        ("protocol.node".to_owned(), node.to_owned()),
    ];
    attributes.extend(
        otel.iter()
            .map(|(key, value)| (format!("protocol.{key}"), (*value).to_owned())),
    );
    attributes.sort();
    attributes
}
