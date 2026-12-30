#![cfg(all(test, feature = "trace-validation"))]
//! A JobLease event that changed a row commits with the row in
//! `baukit_trace_events`. A process killed right after a claim commits still
//! leaves the claim in the trace, and a rolled back enqueue or completion
//! leaves no line behind.

use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore, database_trace_lines};
use baukit_trace::{NdjsonFileSink, SelectedTraceSink, TraceRun};
use jiff::Timestamp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const KIND: &str = "atomic.trace";
const LEASE: Duration = Duration::from_secs(30);
const KILLS: usize = 8;
const COMMIT_POLL: Duration = Duration::from_millis(1);

fn traced_store(
    pool: &PgPool,
    dir: &std::path::Path,
    process: &str,
) -> Result<PostgresJobStore, Box<dyn Error>> {
    let sink = NdjsonFileSink::new(dir, TraceRun::new(process, 0)?);
    Ok(PostgresJobStore::new(pool.clone()).with_trace_sink(SelectedTraceSink::File(sink)))
}

async fn events(pool: &PgPool) -> Result<Vec<Value>, Box<dyn Error>> {
    database_trace_lines(pool)
        .await?
        .iter()
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect()
}

fn has_event(events: &[Value], event: &str, job: Uuid) -> bool {
    let job = job.to_string();
    events.iter().any(|line| {
        line.get("event").and_then(Value::as_str) == Some(event)
            && line.pointer("/args/job").and_then(Value::as_str) == Some(job.as_str())
    })
}

async fn start() -> Result<(baukit_test::PostgresTestContainer, PgPool), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    Ok((fixture, pool))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_login_without_create_writes_to_the_table_the_migrations_step_made()
-> Result<(), Box<dyn Error>> {
    let role = baukit_test::PostgresAppRole::new("trace_app", "app")?;
    let fixture = baukit_test::PostgresTestOptions::new()
        .with_migrations(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations"))
        .with_app_role(role)
        .start()
        .await?;
    let owner = PgPool::connect(fixture.connection_url()).await?;
    let app = PgPool::connect(fixture.app_connection_url().ok_or("no app role")?).await?;
    let dir = tempfile::tempdir()?;
    let job = || NewJob::new(KIND, json!({}), 3);
    sqlx::query("DROP TABLE IF EXISTS baukit_trace_events")
        .execute(&owner)
        .await?;

    let refused = traced_store(&app, dir.path(), "early")?
        .enqueue(job())
        .await;
    assert!(refused.is_err(), "the login created the table");

    baukit_trace::database::create_events_table(&owner).await?;
    baukit_trace::database::create_events_table(&owner).await?;
    let kept = traced_store(&app, dir.path(), "api")?
        .enqueue(job())
        .await?
        .job
        .id;
    assert!(has_event(&events(&app).await?, "Enqueue", kept));
    Ok(())
}

/// Runs one claim on its own runtime and shuts that runtime down the moment
/// the claim's commit is visible, before the store returns. Returns the
/// claimed job, if the claim committed.
async fn kill_after_commit(
    url: &str,
    pool: &PgPool,
    dir: &std::path::Path,
    worker: &str,
) -> Result<Option<Uuid>, Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let (url, dir, owner) = (url.to_owned(), dir.to_path_buf(), worker.to_owned());
    let claim = runtime.spawn(async move {
        let pool = PgPool::connect(&url)
            .await
            .map_err(|error| error.to_string())?;
        let store = traced_store(&pool, &dir, &owner).map_err(|error| error.to_string())?;
        store
            .claim(&owner, &[KIND], Timestamp::now(), LEASE)
            .await
            .map_err(|error| error.to_string())
    });
    let committed = loop {
        let claim_ended = claim.is_finished();
        let held: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM job_outbox WHERE locked_by = $1 AND status = 'running'",
        )
        .bind(worker)
        .fetch_optional(pool)
        .await?;
        if held.is_some() || claim_ended {
            break held;
        }
        tokio::time::sleep(COMMIT_POLL).await;
    };
    runtime.shutdown_background();
    Ok(committed)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_killed_after_its_commit_keeps_its_trace_line() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = start().await?;
    let dir = tempfile::tempdir()?;
    let api = traced_store(&pool, dir.path(), "api")?;
    for index in 0..KILLS {
        api.enqueue(NewJob::new(KIND, json!({ "index": index }), 3))
            .await?;
    }
    let mut killed = Vec::new();
    for index in 0..KILLS {
        let worker = format!("w{index}");
        let job = kill_after_commit(fixture.connection_url(), &pool, dir.path(), &worker)
            .await?
            .ok_or("the claim never committed")?;
        killed.push(job);
    }
    let events = events(&pool).await?;
    for job in killed {
        assert!(
            has_event(&events, "Claim", job),
            "claim of {job} committed without its trace line"
        );
    }
    let files = dir.path().join("JobLease");
    if files.is_dir() {
        for entry in std::fs::read_dir(files)? {
            let text = std::fs::read_to_string(entry?.path())?;
            assert!(
                !text.contains("\"event\":\"Claim\""),
                "the file sink keeps only events that changed no row"
            );
        }
    }
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn rolled_back_writes_leave_no_trace_line() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = start().await?;
    let dir = tempfile::tempdir()?;
    let store = traced_store(&pool, dir.path(), "api")?;

    let mut transaction = pool.begin().await?;
    let phantom = store
        .enqueue_in_transaction(&mut transaction, NewJob::new(KIND, json!({}), 3))
        .await?
        .job
        .id;
    transaction.rollback().await?;

    let mut transaction = pool.begin().await?;
    let kept = store
        .enqueue_in_transaction(&mut transaction, NewJob::new(KIND, json!({}), 3))
        .await?
        .job
        .id;
    transaction.commit().await?;

    let claimed = store
        .claim("w1", &[KIND], Timestamp::now(), LEASE)
        .await?
        .ok_or("no job to claim")?;
    let lease = JobLease::of(&claimed, "w1");
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .complete_lease_in_transaction(&mut transaction, &lease, Timestamp::now())
            .await?
    );
    transaction.rollback().await?;

    let lines = events(&pool).await?;
    assert!(
        !has_event(&lines, "Enqueue", phantom),
        "rolled back enqueue left a line"
    );
    assert!(has_event(&lines, "Enqueue", kept));
    assert!(has_event(&lines, "Claim", kept));
    assert!(
        !has_event(&lines, "Complete", kept),
        "rolled back completion left a line"
    );

    let mut transaction = pool.begin().await?;
    store
        .complete_lease_in_transaction(&mut transaction, &lease, Timestamp::now())
        .await?;
    transaction.commit().await?;
    assert!(has_event(&events(&pool).await?, "Complete", kept));
    pool.close().await;
    drop(fixture);
    Ok(())
}
