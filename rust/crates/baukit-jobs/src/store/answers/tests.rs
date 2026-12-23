use std::{fmt::Debug, path::PathBuf, time::Duration};

use baukit_test::{CuttableLink, PostgresTestContainer};
use jiff::Timestamp;
use serde_json::json;
use tokio::time::timeout;

use crate::{
    ClaimedJob, FailureDisposition, JobLease, JobStore as _, NewJob, PostgresJobStore, StoreError,
    TerminalJobCutoffs,
};

const LIMIT: Duration = Duration::from_millis(500);
const LEASE: Duration = Duration::from_secs(600);
const HANGS: Duration = Duration::from_secs(10);
const JOB_TYPE: &str = "mail.send";
const WORKER: &str = "worker";

struct Fixture {
    _server: PostgresTestContainer,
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
            _server: server,
            link,
            store: PostgresJobStore::new(pool).with_answer_limit(LIMIT),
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
