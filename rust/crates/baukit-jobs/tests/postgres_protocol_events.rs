#![cfg(test)]
//! Every JobLease step exports one `baukit.protocol` span event whose
//! attributes are the step's enum states and counts, never a job or worker id.

use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore};
use baukit_telemetry::testing::TraceCapture;
use jiff::{SignedDuration, Timestamp};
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
        event("api", "Enqueue", &[("attempt", "0")]),
        event("api", "RequestCancel", &[("count", "1")]),
        event("api", "Enqueue", &[("attempt", "0")]),
        event("worker", "Claim", &[("attempt", "1")]),
        event("worker", "Fail", &[("owned", "true"), ("retry", "true")]),
        event("worker", "Claim", &[("attempt", "2")]),
        event("worker", "Sweep", &[("count", "1")]),
        event("worker", "Cancel", &[("owned", "false")]),
    ];
    assert_eq!(capture.protocol_events(), expected);

    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn lease_steps(store: &PostgresJobStore) -> Result<(), Box<dyn Error>> {
    let now = Timestamp::now();
    let first = store
        .enqueue(NewJob::new("protocol.a", json!({}), 3))
        .await?
        .job;
    store.claim("worker-a", &["protocol.a"], now, LEASE).await?;
    let lease = JobLease::new(first.id, "worker-a", 1);
    assert!(store.complete(&lease, now).await?);
    assert!(!store.complete(&lease, now).await?);

    let pending = store
        .enqueue(NewJob::new("protocol.b", json!({}), 3))
        .await?
        .job;
    assert!(store.request_cancellation(pending.id, now).await?);

    let failing = store
        .enqueue(NewJob::new("protocol.c", json!({}), 2))
        .await?
        .job;
    store
        .claim("worker-a", &["protocol.c"], now, Duration::from_secs(1))
        .await?;
    let lease = JobLease::new(failing.id, "worker-a", 1);
    store.record_failure(&lease, true, now, "boom", now).await?;
    store
        .claim("worker-a", &["protocol.c"], now, Duration::from_secs(1))
        .await?;
    let later = now.checked_add(SignedDuration::from_secs(60))?;
    store
        .claim("worker-b", &["protocol.c"], later, LEASE)
        .await?;
    assert!(
        !store
            .cancel(&JobLease::new(failing.id, "worker-a", 2), later)
            .await?
    );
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
