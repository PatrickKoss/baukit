//! Rows that a product's own event handler writes for people who erased their account.

use std::{error::Error, future::Future, sync::Arc, time::Duration};

use baukit_erasure::{PostgresErasureStore, test_support::started_hash_keys};
use baukit_suite::platform::{
    EventContext, EventWriteGuard, PLATFORM_MIGRATION_SQL, PlatformError, PlatformEvent,
    PlatformEventDecoder, PlatformEventHandler, PlatformInbox as _, PostgresPlatformInbox,
    ReceiptOutcome, SubjectAccounts, Unprepared,
};
use baukit_test::PostgresTestContainer;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use tokio::{sync::Notify, task::JoinHandle};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PRODUCT_SQL: &str = "CREATE TABLE accounts (subject text PRIMARY KEY);
    CREATE TABLE seats (subject text PRIMARY KEY);";
const LOCK_POLL: Duration = Duration::from_millis(10);
const LOCK_POLLS: u32 = 1_000;

struct Accounts;

impl SubjectAccounts for Accounts {
    async fn has_account(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE subject = $1)")
            .bind(subject)
            .fetch_one(connection)
            .await
    }
}

/// Stores a seat for every holder, as the answer to a pull of all seats would.
struct SeatHandler {
    guard: EventWriteGuard<Accounts>,
    holders: Vec<&'static str>,
    pause: Option<Arc<Pause>>,
}

#[derive(Default)]
struct Pause {
    written: Notify,
    go_on: Notify,
}

impl PlatformEventHandler for SeatHandler {
    type Prepared = Unprepared;

    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        let known_at = event.envelope().occurred_at;
        let mut writes = self.guard.lock(context, known_at, &self.holders).await?;
        for holder in &self.holders {
            let Some(connection) = writes.connection_for(holder)? else {
                continue;
            };
            sqlx::query("INSERT INTO seats (subject) VALUES ($1) ON CONFLICT DO NOTHING")
                .bind(holder)
                .execute(connection)
                .await
                .map_err(|_| PlatformError::Unavailable)?;
        }
        if let Some(pause) = &self.pause {
            pause.written.notify_one();
            pause.go_on.notified().await;
        }
        Ok(())
    }
}

type Delivery = JoinHandle<Result<ReceiptOutcome, PlatformError>>;

struct World {
    _database: PostgresTestContainer,
    pool: PgPool,
    erasures: PostgresErasureStore,
}

impl World {
    async fn new() -> TestResult<Self> {
        let database = baukit_test::start_postgres().await?;
        let pool = PgPool::connect(database.connection_url()).await?;
        for migration in [
            baukit_jobs::POSTGRES_MIGRATION_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
            baukit_erasure::POSTGRES_MIGRATION_SQL,
            baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
            baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
            baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
            PLATFORM_MIGRATION_SQL,
            PRODUCT_SQL,
        ] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        let erasures = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
        Ok(Self {
            _database: database,
            pool,
            erasures,
        })
    }

    fn handler(&self, holders: &[&'static str]) -> SeatHandler {
        SeatHandler {
            guard: EventWriteGuard::new(self.erasures.clone(), Accounts),
            holders: holders.to_vec(),
            pause: None,
        }
    }

    fn deliver(
        &self,
        id: &str,
        occurred_at: Timestamp,
        handler: SeatHandler,
    ) -> TestResult<Delivery> {
        let body = serde_json::to_vec(&json!({
            "eventId": id,
            "type": "hub.organization.updated",
            "userId": "018f1234-5678-7abc-8def-012345678901",
            "occurredAt": format!("{occurred_at:.3}"),
            "sourceApp": "hub",
            "schemaVersion": 1,
            "payload": {
                "organizationId": "018f1234-5678-7abc-8def-012345678901",
                "revision": 1,
            },
        }))?;
        let event =
            PlatformEventDecoder::new("hub".to_owned(), None)?.decode(&body, Timestamp::now())?;
        let inbox = PostgresPlatformInbox::new(self.pool.clone());
        Ok(tokio::spawn(async move {
            inbox.receive(&event, [7; 32], &handler).await
        }))
    }

    async fn receive(
        &self,
        id: &str,
        occurred_at: Timestamp,
        holders: &[&'static str],
    ) -> TestResult {
        let delivery = self.deliver(id, occurred_at, self.handler(holders))?;
        assert_eq!(delivery.await??, ReceiptOutcome::Applied);
        Ok(())
    }

    /// Deletes and fences `subject` in a transaction that the caller commits.
    async fn begin_erasure(
        &self,
        subject: &str,
    ) -> TestResult<sqlx::Transaction<'static, sqlx::Postgres>> {
        let mut erasure = self.pool.begin().await?;
        self.erasures.fence_subject(&mut erasure, subject).await?;
        for delete in [
            "DELETE FROM seats WHERE subject = $1",
            "DELETE FROM accounts WHERE subject = $1",
        ] {
            sqlx::query(delete)
                .bind(subject)
                .execute(&mut *erasure)
                .await?;
        }
        Ok(erasure)
    }

    async fn erase(&self, subject: &str) -> TestResult {
        Ok(self.begin_erasure(subject).await?.commit().await?)
    }

    async fn sign_in_again(&self, subject: &str) -> TestResult {
        let login = Some(Timestamp::now() + SignedDuration::from_secs(1));
        let mut write = self.erasures.begin_guarded_write(subject, login).await?;
        sqlx::query("INSERT INTO accounts (subject) VALUES ($1)")
            .bind(subject)
            .execute(&mut *write)
            .await?;
        Ok(write.commit().await?)
    }

    async fn seats(&self) -> TestResult<Vec<String>> {
        Ok(
            sqlx::query_scalar("SELECT subject FROM seats ORDER BY subject")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    async fn someone_waits_for_a_lock(&self) -> TestResult {
        for _ in 0..LOCK_POLLS {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&self.pool)
            .await?;
            if waiting {
                return Ok(());
            }
            tokio::time::sleep(LOCK_POLL).await;
        }
        Err("nobody waits for a lock".into())
    }

    /// How many of `holders` an event has locked while another transaction holds `taken`.
    async fn locked_beside(
        &self,
        id: &str,
        taken: &str,
        holders: &[&'static str],
    ) -> TestResult<i64> {
        let mut other = self.pool.begin().await?;
        self.erasures.lock_subjects(&mut other, &[taken]).await?;
        let delivery = self.deliver(id, Timestamp::now(), self.handler(holders))?;
        self.someone_waits_for_a_lock().await?;
        let locks: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(&self.pool)
        .await?;
        other.commit().await?;
        delivery.await??;
        Ok(locks - 1)
    }
}

async fn with_world<F: Future<Output = TestResult>>(
    test: impl FnOnce(Arc<World>) -> F,
) -> TestResult {
    test(Arc::new(World::new().await?)).await?;
    baukit_test::assertions::check();
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_skips_an_erased_person_and_writes_the_others() -> TestResult {
    with_world(|world| async move {
        world.sign_in_again("alice").await?;
        let before = Timestamp::now();
        world.receive("first", before, &["alice", "bob"]).await?;
        assert_eq!(world.seats().await?, ["alice", "bob"]);

        world.erase("alice").await?;
        world
            .receive("late", before, &["alice", "bob", "carol"])
            .await?;
        assert_eq!(world.seats().await?, ["bob", "carol"]);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_person_who_comes_back_gets_rows_from_new_events_only() -> TestResult {
    with_world(|world| async move {
        let before = Timestamp::now();
        world.erase("alice").await?;
        world
            .receive("still-away", Timestamp::now(), &["alice"])
            .await?;
        assert!(world.seats().await?.is_empty());

        world.sign_in_again("alice").await?;
        world.receive("old", before, &["alice"]).await?;
        assert!(world.seats().await?.is_empty());
        world.receive("new", Timestamp::now(), &["alice"]).await?;
        assert_eq!(world.seats().await?, ["alice"]);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_waits_for_a_running_erasure_and_then_skips_the_person() -> TestResult {
    with_world(|world| async move {
        let erasure = world.begin_erasure("alice").await?;
        let handler = world.handler(&["alice", "bob"]);
        let delivery = world.deliver("during", Timestamp::now(), handler)?;
        world.someone_waits_for_a_lock().await?;
        erasure.commit().await?;
        assert_eq!(delivery.await??, ReceiptOutcome::Applied);
        assert_eq!(world.seats().await?, ["bob"]);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_waits_for_a_running_event_and_deletes_its_rows() -> TestResult {
    with_world(|world| async move {
        let pause = Arc::new(Pause::default());
        let handler = SeatHandler {
            pause: Some(Arc::clone(&pause)),
            ..world.handler(&["alice", "bob"])
        };
        let delivery = world.deliver("running", Timestamp::now(), handler)?;
        pause.written.notified().await;
        let (erased, released) = tokio::join!(world.erase("alice"), async {
            let waited = world.someone_waits_for_a_lock().await;
            pause.go_on.notify_one();
            waited
        });
        erased?;
        released?;
        assert_eq!(delivery.await??, ReceiptOutcome::Applied);
        assert_eq!(world.seats().await?, ["bob"]);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn events_lock_the_same_people_in_the_same_order() -> TestResult {
    with_world(|world| async move {
        let mut locked = Vec::new();
        for taken in ["alice", "bob"] {
            let forward = world
                .locked_beside(&format!("forward-{taken}"), taken, &["alice", "bob"])
                .await?;
            let backward = world
                .locked_beside(&format!("backward-{taken}"), taken, &["bob", "alice"])
                .await?;
            assert_eq!(forward, backward);
            locked.push(forward);
        }
        locked.sort_unstable();
        assert_eq!(locked, [0, 1]);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_guard_refuses_a_person_it_did_not_lock_and_a_detached_context() -> TestResult {
    with_world(|world| async move {
        let guard = EventWriteGuard::new(world.erasures.clone(), Accounts);
        let now = Timestamp::now();
        let mut transaction = world.pool.begin().await?;
        let mut context = EventContext::with_postgres(&mut transaction);
        let mut writes = guard.lock(&mut context, now, &["alice"]).await?;
        assert!(writes.connection_for("alice")?.is_some());
        assert_eq!(
            writes.connection_for("bob").err(),
            Some(PlatformError::Unavailable)
        );
        let mut detached = EventContext::detached();
        let refused = guard.lock(&mut detached, now, &["alice"]).await;
        assert_eq!(refused.err(), Some(PlatformError::Unavailable));
        Ok(())
    })
    .await
}
