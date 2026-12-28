use std::time::Duration;

use baukit_test::PostgresTestContainer;
use jiff::Timestamp;
use sqlx::{Connection as _, PgConnection, PgPool};
use tokio::time::{sleep, timeout};

use super::super::{PLATFORM_MIGRATION_SQL, PostgresPlatformInbox};
use crate::platform::{PlatformError, SuiteInboxTrace};

const LIMIT: Duration = Duration::from_secs(1);
const HANGS: Duration = Duration::from_secs(20);
const WAITING: &str = "SELECT EXISTS (SELECT FROM pg_stat_activity \
     WHERE wait_event_type = 'Lock' AND datname = current_database())";

struct Fixture {
    server: PostgresTestContainer,
    pool: PgPool,
}

impl Fixture {
    async fn with_an_old_receipt() -> Self {
        let server = baukit_test::start_postgres()
            .await
            .expect("start PostgreSQL");
        let pool = PgPool::connect(server.connection_url())
            .await
            .expect("connect");
        for statement in [
            PLATFORM_MIGRATION_SQL,
            "CREATE SEQUENCE baukit_trace_seq",
            "INSERT INTO platform_inbound_receipts(event_id, body_hash, received_at) \
             VALUES ('old', decode(repeat('00', 32), 'hex'), now() - interval '40 days')",
        ] {
            sqlx::raw_sql(statement)
                .execute(&pool)
                .await
                .expect(statement);
        }
        Self { server, pool }
    }

    async fn purge_ends_while_the_table_is_locked(&self, inbox: PostgresPlatformInbox) {
        let mut holder = PgConnection::connect(self.server.connection_url())
            .await
            .expect("connect");
        let mut held = holder.begin().await.expect("begin");
        sqlx::raw_sql("LOCK TABLE platform_inbound_receipts IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *held)
            .await
            .expect("lock");

        let refused = timeout(HANGS, inbox.purge_within(LIMIT, Timestamp::now(), 10))
            .await
            .expect("the purge ends while the lock is held");
        assert_eq!(refused, Err(PlatformError::Unavailable));
        timeout(HANGS, async {
            while sqlx::query_scalar::<_, bool>(WAITING)
                .fetch_one(&mut *held)
                .await
                .expect("sessions")
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the statement ends on the server");

        held.rollback().await.expect("release");
        let purged = inbox.purge_received_before(Timestamp::now(), 10).await;
        assert_eq!(purged, Ok(1));
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_purge_ends_at_its_limit_while_another_session_holds_the_table() {
    let fixture = Fixture::with_an_old_receipt().await;
    let inbox =
        PostgresPlatformInbox::new(fixture.pool.clone()).with_trace(SuiteInboxTrace::disabled());
    fixture.purge_ends_while_the_table_is_locked(inbox).await;
}

#[cfg(feature = "trace-validation")]
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_traced_purge_ends_at_its_limit_too() {
    use baukit_trace::{NdjsonFileSink, SelectedTraceSink, TraceRun, database};

    let fixture = Fixture::with_an_old_receipt().await;
    database::create_events_table(&fixture.pool)
        .await
        .expect("the trace table");
    let dir = tempfile::tempdir().expect("a folder");
    let run = TraceRun::new("inbox", 0).expect("a run");
    let sink = SelectedTraceSink::File(NdjsonFileSink::new(dir.path(), run));
    let inbox = PostgresPlatformInbox::new(fixture.pool.clone())
        .with_trace(SuiteInboxTrace::from_sink(sink));
    fixture.purge_ends_while_the_table_is_locked(inbox).await;
    let lines = database::database_trace_lines(&fixture.pool)
        .await
        .expect("trace lines");
    assert_eq!(lines.len(), 1, "{lines:?}");
}
