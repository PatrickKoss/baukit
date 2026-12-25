#![cfg(test)]
//! An attempt that completes its job while the worker gives up on it is a success.
use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_core::clock::{Clock as _, SystemClock};
use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobLease, JobStore, MemoryJobStore, NewJob,
    PostgresJobStore, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use baukit_telemetry::metrics::set_default_local_recorder;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use serde_json::json;
use sqlx::PgPool;

const KIND: &str = "completed.attempt";
const POLL: Duration = Duration::from_millis(10);
const JOB_TIMEOUT: Duration = Duration::from_millis(500);
const SHORT_LEASE: Duration = Duration::from_secs(3);
const NEVER: Duration = Duration::from_hours(1);
const WAIT: Duration = Duration::from_secs(30);
/// Holds up a commit that completes a job, until the test gives the lock back.
const SLOW_COMMIT: &str = "CREATE FUNCTION wait_at_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(1); RETURN NULL; END; $$; CREATE CONSTRAINT TRIGGER wait_at_commit AFTER UPDATE ON job_outbox DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.status = 'succeeded') EXECUTE FUNCTION wait_at_commit()";

/// Completes the job in a transaction of its own, whose answer the worker never gets.
struct CompletesUnheard(PostgresJobStore);

impl JobHandler for CompletesUnheard {
    fn job_types(&self) -> &'static [&'static str] {
        &[KIND]
    }

    async fn handle(
        &self,
        _job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        let completed = self
            .0
            .complete(cancellation.lease(), SystemClock.now())
            .await;
        assert!(matches!(completed, Ok(true)), "{completed:?}");
        std::future::pending().await
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_completion_that_commits_after_the_timeout_is_a_success() -> Result<(), Box<dyn Error>> {
    let database = Database::start().await?;
    sqlx::raw_sql(SLOW_COMMIT).execute(&database.pool).await?;
    let mut commits = database.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(1)")
        .execute(&mut *commits)
        .await?;
    let config = WorkerConfig {
        job_timeout: JOB_TIMEOUT,
        ..config()
    };

    let released = async {
        database.wait_for_lock_waits(2).await?;
        commits.commit().await?;
        Ok(())
    };
    database.assert_success(config, released).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_completion_that_a_heartbeat_sees_first_is_a_success() -> Result<(), Box<dyn Error>> {
    let database = Database::start().await?;
    let config = WorkerConfig {
        lease_duration: SHORT_LEASE,
        job_timeout: NEVER,
        ..config()
    };
    database.assert_success(config, async { Ok(()) }).await
}

#[tokio::test]
async fn memory_store_names_only_the_attempt_that_completed_the_job() -> Result<(), Box<dyn Error>>
{
    assert_completed_by(&MemoryJobStore::new()).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_store_names_only_the_attempt_that_completed_the_job() -> Result<(), Box<dyn Error>>
{
    let database = Database::start().await?;
    assert_completed_by(&PostgresJobStore::new(database.pool.clone())).await
}

async fn assert_completed_by(store: &impl JobStore) -> Result<(), Box<dyn Error>> {
    store.enqueue(NewJob::new(KIND, json!({}), 3)).await?;
    let start = SystemClock.now();
    let mut leases = Vec::new();
    for now in [start, start + SHORT_LEASE * 2] {
        let job = store.claim("worker", &[KIND], now, SHORT_LEASE).await?;
        leases.push(JobLease::of(&job.ok_or("no job to claim")?, "worker"));
    }
    let [lost, held] = &leases[..] else {
        return Err("two leases".into());
    };
    assert!(!store.completed_by(held).await?);
    assert!(store.complete(held, start + SHORT_LEASE * 2).await?);
    assert!(store.completed_by(held).await?);
    assert!(!store.completed_by(lost).await?);
    Ok(())
}

fn config() -> WorkerConfig {
    WorkerConfig {
        poll_interval: POLL,
        idle_poll_max: POLL,
        retry_initial: POLL,
        retry_max: POLL,
        cancellation_poll_interval: NEVER,
        ..WorkerConfig::default()
    }
}

struct Database {
    _container: baukit_test::PostgresTestContainer,
    pool: PgPool,
}

impl Database {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let container = baukit_test::start_postgres_with_migrations(migrations).await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        Ok(Self {
            _container: container,
            pool,
        })
    }

    async fn assert_success(
        &self,
        config: WorkerConfig,
        meanwhile: impl Future<Output = Result<(), Box<dyn Error>>>,
    ) -> Result<(), Box<dyn Error>> {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = set_default_local_recorder(&recorder);
        let store = Arc::new(PostgresJobStore::new(self.pool.clone()));
        let job = store.enqueue(NewJob::new(KIND, json!({}), 3)).await?.job;
        let handler = Arc::new(CompletesUnheard(PostgresJobStore::new(self.pool.clone())));
        let shutdown = ShutdownToken::new(WAIT);
        let worker = tokio::spawn(WorkerRunner::new(store, handler, config)?.run(shutdown.clone()));
        meanwhile.await?;

        let counted = tokio::time::timeout(WAIT, async {
            loop {
                let counted = counters(&snapshotter);
                if !counted.is_empty() {
                    return counted;
                }
                tokio::time::sleep(POLL).await;
            }
        })
        .await?;
        shutdown.trigger();
        worker.await??;

        let row: (String, i32, Option<String>) =
            sqlx::query_as("SELECT status, attempts, last_error FROM job_outbox WHERE id = $1")
                .bind(job.id)
                .fetch_one(&self.pool)
                .await?;
        assert_eq!(row, ("succeeded".to_owned(), 1, None));
        assert_eq!(counted, ["worker_job_runs_total success 1"]);
        Ok(())
    }

    async fn wait_for_lock_waits(&self, expected: i64) -> Result<(), Box<dyn Error>> {
        tokio::time::timeout(WAIT, async {
            while sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'")
                .fetch_one(&self.pool)
                .await?
                < expected
            {
                tokio::time::sleep(POLL).await;
            }
            Ok::<(), sqlx::Error>(())
        })
        .await??;
        Ok(())
    }
}

/// The run and lost-lease counters that are not zero.
fn counters(snapshotter: &Snapshotter) -> Vec<String> {
    let mut counters = Vec::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        let key = key.key();
        let counted = ["worker_job_runs_total", "worker_lease_expired_total"].contains(&key.name());
        if let (true, DebugValue::Counter(count @ 1..)) = (counted, value) {
            let outcome = key.labels().find(|label| label.key() == "outcome");
            let outcome = outcome.map_or("", |label| label.value());
            counters.push(format!("{} {outcome} {count}", key.name()));
        }
    }
    counters
}
