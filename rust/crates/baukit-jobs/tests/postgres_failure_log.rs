#![cfg(test)]
//! A job that fails outside its own attempt leaves the same log line as one that fails in it.
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore};
use baukit_telemetry::testing::TraceCapture;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(60);
const KIND: &str = "logged.job";
const OTHER_KIND: &str = "other.job";
const FAILED: &str = "job failed";

/// The twin of a product trigger that fails a job where a cancellation would end it.
const FAIL_WHEN_CANCELLED: &str = "
    CREATE FUNCTION fail_when_cancelled() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        NEW.status = 'failed';
        NEW.failure_reason = 'permanent';
        NEW.last_error = 'cancelled for Ada Lovelace';
        RETURN NEW;
    END; $$;
    CREATE TRIGGER fail_when_cancelled BEFORE UPDATE OF status ON job_outbox
    FOR EACH ROW WHEN (NEW.status = 'cancelled') EXECUTE FUNCTION fail_when_cancelled();";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_writes_one_warning_per_job_whose_last_lease_expired() -> Result<(), Box<dyn Error>>
{
    let (fixture, pool, store) = fixture().await?;
    let capture = TraceCapture::install();
    let now = Timestamp::now();
    let mut expired = [
        run(&store, 1, now).await?.job_id.to_string(),
        run(&store, 1, now).await?.job_id.to_string(),
    ];
    run(&store, 2, now).await?;
    let later = now + SignedDuration::try_from(LEASE)?;

    for _ in 0..3 {
        let claimed = store.claim("worker-b", &[OTHER_KIND], later, LEASE).await?;
        assert!(claimed.is_none());
    }

    let lines = failures(&capture);
    let mut logged: Vec<_> = lines
        .iter()
        .map(|line| line["job_id"].as_str().unwrap_or_default().to_owned())
        .collect();
    logged.sort();
    expired.sort();
    assert_eq!(logged, expired);
    for line in &lines {
        assert_line(line, 1, 1, "lease_expired");
    }
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_expired_last_lease_is_logged_as_such_when_the_row_has_an_earlier_error()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let capture = TraceCapture::install();
    let now = Timestamp::now();
    let job_id = run(&store, 1, now).await?.job_id;
    sqlx::query("UPDATE job_outbox SET last_error = 'provider_busy' WHERE id = $1")
        .bind(job_id)
        .execute(&pool)
        .await?;
    let later = now + SignedDuration::try_from(LEASE)?;

    store.claim("worker-b", &[OTHER_KIND], later, LEASE).await?;

    let lines = failures(&capture);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_line(&lines[0], 1, 1, "lease_expired");
    let kept: Option<String> =
        sqlx::query_scalar("SELECT last_error FROM job_outbox WHERE id = $1")
            .bind(job_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept.as_deref(), Some("provider_busy"));
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_cancellation_that_a_trigger_turns_into_a_failure_writes_a_warning()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    sqlx::raw_sql(FAIL_WHEN_CANCELLED).execute(&pool).await?;
    let capture = TraceCapture::install();
    let now = Timestamp::now();

    let running = run(&store, 3, now).await?;
    assert!(store.request_cancellation(running.job_id, now).await?);
    assert_eq!(failures(&capture), Vec::<Value>::new());
    assert!(store.cancel(&running, now).await?);

    let abandoned = run(&store, 3, now).await?;
    assert!(store.request_cancellation(abandoned.job_id, now).await?);
    let later = now + SignedDuration::try_from(LEASE)?;
    assert!(
        store
            .claim("worker-b", &[OTHER_KIND], later, LEASE)
            .await?
            .is_none()
    );

    let pending = NewJob::new_at(KIND, json!({}), 3, now);
    let pending = store.enqueue(pending).await?.job.id;
    assert!(store.request_cancellation(pending, now).await?);

    let lines = failures(&capture);
    let logged: Vec<_> = lines
        .iter()
        .map(|line| line["job_id"].as_str().unwrap_or_default().to_owned())
        .collect();
    let ended = [running.job_id, abandoned.job_id, pending].map(|id: Uuid| id.to_string());
    assert_eq!(logged, ended);
    assert_line(&lines[0], 1, 3, "unclassified");
    assert_line(&lines[1], 1, 3, "unclassified");
    assert_line(&lines[2], 0, 3, "unclassified");
    assert!(
        capture
            .log_lines()
            .iter()
            .all(|line| !line.to_string().contains("Lovelace"))
    );
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_cancelled_job_writes_nothing() -> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let capture = TraceCapture::install();
    let now = Timestamp::now();
    let running = run(&store, 1, now).await?;
    assert!(store.request_cancellation(running.job_id, now).await?);
    assert!(store.cancel(&running, now).await?);
    let abandoned = run(&store, 1, now).await?;
    assert!(store.request_cancellation(abandoned.job_id, now).await?);
    let later = now + SignedDuration::try_from(LEASE)?;
    store.claim("worker-b", &[OTHER_KIND], later, LEASE).await?;

    assert_eq!(failures(&capture), Vec::<Value>::new());
    pool.close().await;
    drop(fixture);
    Ok(())
}

fn failures(capture: &TraceCapture) -> Vec<Value> {
    let mut lines = capture.log_lines();
    lines.retain(|line| line["message"] == FAILED);
    lines
}

fn assert_line(line: &Value, attempt: u32, max_attempts: u32, code: &str) {
    assert_eq!(line["level"], "WARN");
    assert_eq!(line["job_kind"], KIND);
    assert_eq!(line["job_attempt"], attempt);
    assert_eq!(line["job_max_attempts"], max_attempts);
    assert_eq!(line["error_code"], code);
}

async fn run(
    store: &PostgresJobStore,
    max_attempts: u32,
    now: Timestamp,
) -> Result<JobLease, Box<dyn Error>> {
    store
        .enqueue(NewJob::new_at(KIND, json!({}), max_attempts, now))
        .await?;
    let claimed = store.claim("worker-a", &[KIND], now, LEASE).await?;
    Ok(JobLease::of(&claimed.ok_or("a claimed job")?, "worker-a"))
}

async fn fixture()
-> Result<(baukit_test::PostgresTestContainer, PgPool, PostgresJobStore), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    Ok((fixture, pool, store))
}
