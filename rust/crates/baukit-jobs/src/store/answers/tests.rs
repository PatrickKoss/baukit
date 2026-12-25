use std::{fmt::Debug, path::PathBuf, time::Duration};

use baukit_test::{CuttableLink, PostgresTestContainer};
use jiff::Timestamp;
use serde_json::json;
use sqlx::{Connection as _, PgConnection};
use tokio::time::{sleep, timeout};

use crate::{
    ClaimedJob, FailureDisposition, JobLease, JobStore as _, NewJob, PostgresJobStore, StoreError,
    TerminalJobCutoffs,
};

const LIMIT: Duration = Duration::from_secs(1);
const LEASE: Duration = Duration::from_secs(600);
/// Twice the limit and the 5 seconds that a connection has to close, with room for a slow host.
const HANGS: Duration = Duration::from_secs(20);
const JOB_TYPE: &str = "mail.send";
const WORKER: &str = "worker";

struct Fixture {
    server: PostgresTestContainer,
    link: CuttableLink,
    store: PostgresJobStore,
}

impl Fixture {
    async fn start() -> Self {
        let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let server = baukit_test::start_postgres_with_migrations(migrations)
            .await
            .expect("start PostgreSQL");
        let link = CuttableLink::open(server.connection_url())
            .await
            .expect("open the link");
        let pool = link.pool_of_one().await.expect("connect");
        Self {
            server,
            link,
            store: PostgresJobStore::new(pool)
                .with_answer_limit(LIMIT)
                .with_purge_limit(LIMIT),
        }
    }

    /// Fails `operation` with a cut and returns what the next call of it answers. The pool has one
    /// place, so that call needs the place of the first one.
    async fn after_a_cut<T: Debug>(
        &self,
        operation: impl AsyncFn(&PostgresJobStore) -> Result<T, StoreError>,
    ) -> T {
        self.link.cut_idle(self.store.pool()).await;
        let error = timeout(HANGS, operation(&self.store))
            .await
            .expect("the operation ends")
            .expect_err("no answer");
        assert!(matches!(error, StoreError::Database(_)), "{error}");
        timeout(HANGS, operation(&self.store))
            .await
            .expect("the place is free")
            .expect("the next call works")
    }

    async fn enqueue(&self) {
        let job = NewJob::new(JOB_TYPE, json!({}), 3);
        self.store.enqueue(job).await.expect("enqueue");
    }

    async fn claimed(&self) -> JobLease {
        self.enqueue().await;
        let job = claim(&self.store).await.expect("claim").expect("a job");
        JobLease {
            job_id: job.id,
            worker_id: WORKER.to_owned(),
            attempt: job.attempts,
        }
    }
}

async fn claim(store: &PostgresJobStore) -> Result<Option<ClaimedJob>, StoreError> {
    store
        .claim(WORKER, &[JOB_TYPE], Timestamp::now(), LEASE)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_worker_claims_again_after_a_cut() {
    let fixture = Fixture::start().await;
    fixture.enqueue().await;

    let job = fixture.after_a_cut(claim).await;

    assert!(job.is_some());
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_worker_renews_and_completes_its_job_after_a_cut() {
    let fixture = Fixture::start().await;
    let lease = fixture.claimed().await;

    let renewed = fixture
        .after_a_cut(async |store| store.heartbeat(&lease, LEASE, Timestamp::now()).await)
        .await;
    let cancelled = fixture
        .after_a_cut(async |store| store.cancellation_requested(lease.job_id).await)
        .await;
    let completed = fixture
        .after_a_cut(async |store| store.complete(&lease, Timestamp::now()).await)
        .await;

    assert_eq!((renewed, cancelled, completed), (true, false, true));
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_worker_records_a_failure_after_a_cut() {
    let fixture = Fixture::start().await;
    let lease = fixture.claimed().await;

    let recorded = fixture
        .after_a_cut(async |store| {
            let now = Timestamp::now();
            store
                .record_failure(&lease, true, now, "refused", now)
                .await
        })
        .await;

    assert_eq!(recorded, Some(FailureDisposition::Retry));
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn enqueue_sampling_and_cleanup_work_after_a_cut() {
    let fixture = Fixture::start().await;

    fixture
        .after_a_cut(async |store| store.enqueue(NewJob::new(JOB_TYPE, json!({}), 3)).await)
        .await;
    let depth = fixture
        .after_a_cut(async |store| store.queue_depth(&[JOB_TYPE]).await)
        .await;
    fixture.after_a_cut(async |store| store.ready().await).await;
    let now = Timestamp::now();
    let cutoffs = TerminalJobCutoffs {
        succeeded_before: now,
        cancelled_before: now,
        failed_before: now,
    };
    let cleaned = fixture
        .after_a_cut(async |store| store.cleanup_terminal_jobs(cutoffs, 10).await)
        .await;

    assert_eq!(depth.pending, 1);
    assert_eq!(cleaned.succeeded, 0);
}

/// The lock that the function `slow` of a trigger waits for, until this connection closes.
struct Gate(PgConnection);

impl Gate {
    async fn close(fixture: &Fixture, trigger: &'static str) -> Self {
        let mut gate = PgConnection::connect(fixture.server.connection_url())
            .await
            .expect("connect");
        for statement in [
            "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql \
             AS 'BEGIN PERFORM pg_advisory_xact_lock_shared(1); RETURN NULL; END'",
            trigger,
            "SELECT pg_advisory_lock(1)",
        ] {
            sqlx::raw_sql(statement)
                .execute(&mut gate)
                .await
                .expect(statement);
        }
        Self(gate)
    }

    async fn is_reached(&mut self) {
        const WAITS: &str = "SELECT EXISTS (SELECT FROM pg_stat_activity \
             WHERE wait_event = 'advisory' AND datname = current_database())";
        while !sqlx::query_scalar::<_, bool>(WAITS)
            .fetch_one(&mut self.0)
            .await
            .expect("sessions")
        {
            sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_purge_batch_may_take_longer_than_another_operation() {
    let fixture = Fixture::start().await;
    let lease = fixture.claimed().await;
    let done = fixture.store.complete(&lease, Timestamp::now()).await;
    assert!(done.expect("complete"));
    let mut gate = Gate::close(
        &fixture,
        "CREATE TRIGGER slow AFTER DELETE ON job_outbox EXECUTE FUNCTION slow()",
    )
    .await;
    let tomorrow = Timestamp::now() + jiff::SignedDuration::from_hours(24);
    let cutoffs = TerminalJobCutoffs {
        succeeded_before: tomorrow,
        cancelled_before: tomorrow,
        failed_before: tomorrow,
    };
    let store = fixture.store.clone().with_purge_limit(HANGS);

    let (cleaned, reached) = tokio::join!(store.cleanup_terminal_jobs(cutoffs, 10), async {
        let reached = timeout(HANGS, gate.is_reached()).await;
        sleep(LIMIT * 3 / 2).await;
        drop(gate);
        reached
    });

    reached.expect("the batch waits");
    assert_eq!(cleaned.expect("the batch ends").succeeded, 1);
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_enqueue_whose_commit_got_no_answer_can_be_repeated_with_its_key() {
    let fixture = Fixture::start().await;
    let gate = Gate::close(
        &fixture,
        "CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON job_outbox \
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION slow()",
    )
    .await;
    let enqueue = async || {
        let job = NewJob::new(JOB_TYPE, json!({}), 3).idempotency_key("order-1");
        fixture.store.enqueue(job).await
    };

    let error = enqueue().await.expect_err("the commit is too slow");
    drop(gate);
    let repeated = enqueue().await.expect("the repeated call works");

    let StoreError::Database(sqlx::Error::Io(error)) = error else {
        panic!("{error}");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(!repeated.created);
}
