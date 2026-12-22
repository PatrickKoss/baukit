#![cfg(test)]
//! What only PostgreSQL shows about managed keys: locks, the foreign key under concurrent
//! transactions, and the limits of a step.

use std::{
    collections::BTreeMap,
    pin::pin,
    str::FromStr as _,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Context, Poll, Waker},
    time::Duration,
};

use baukit_credential_vault::managed::{
    DATA_KEYS_MIGRATION_SQL, DeleteOutcome, KeyChange, KeyChangeLog, KeyRingStep as _,
    KeyRingStore as _, KeyRotation, KeyState, ManagedKeyError, ManagedKeys, PassTime,
    PostgresKeyRingStep, PostgresKeyRingStore, ResealBatch, RingKeys, RotationSchedule,
    RowWriteError, SealedRows,
};
use baukit_test::{PostgresTestContainer, PostgresTestOptions, TraceCapture};
use sqlx::{
    Connection as _, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use testcontainers::core::{CmdWaitFor, ExecCommand};

use crate::{postgres, rows, support};
use postgres::{PostgresRows, TestError, postgres, postgres_with};
use rows::{read, replaced_root, seal};
use support::{DAY, at, ring, root};

const INSTANCES: usize = 4;
const FIVE_MINUTES: i64 = 5 * 60;

/// Writes each change through the connection of its step, as an audit adapter does.
struct ChangeTable;

impl KeyChangeLog<PostgresKeyRingStep> for ChangeTable {
    async fn record(
        &self,
        step: &mut PostgresKeyRingStep,
        change: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        sqlx::query("INSERT INTO key_changes (version, change) VALUES ($1, $2)")
            .bind(change.version)
            .bind(change.kind.as_str())
            .execute(step.connection())
            .await?;
        Ok(())
    }
}

/// Loses its entry to a database error and reports success.
struct SilentLog;

impl KeyChangeLog<PostgresKeyRingStep> for SilentLog {
    async fn record(
        &self,
        step: &mut PostgresKeyRingStep,
        _: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        hide_an_error(step).await;
        Ok(())
    }
}

/// Reseals like [`PostgresRows`], then hides a database error.
struct SilentRows(PostgresRows);

impl SealedRows<PostgresKeyRingStep> for SilentRows {
    type Cursor = String;

    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        self.0.count_by_version(step).await
    }

    async fn reseal(
        &self,
        step: &mut PostgresKeyRingStep,
        keys: &RingKeys,
        after: Option<&String>,
        limit: u32,
    ) -> Result<ResealBatch<String>, ManagedKeyError> {
        let batch = self.0.reseal(step, keys, after, limit).await?;
        hide_an_error(step).await;
        Ok(batch)
    }
}

async fn hide_an_error(step: &mut PostgresKeyRingStep) {
    let failed = sqlx::query("SELECT 1 / 0").execute(step.connection()).await;
    assert!(failed.is_err());
}

struct Instance {
    store: PostgresKeyRingStore,
    keys: ManagedKeys<PostgresKeyRingStore>,
    rows: PostgresRows,
    rotation: KeyRotation<PostgresKeyRingStore, PostgresRows, ChangeTable>,
}

fn instance(pool: &PgPool, root: baukit_credential_vault::managed::RootKey) -> Instance {
    let store = PostgresKeyRingStore::new(pool.clone());
    let keys = ManagedKeys::new(store.clone(), ring(), root);
    let rows = PostgresRows {
        pool: pool.clone(),
        ring: ring(),
    };
    let schedule = RotationSchedule::default();
    let rotation = KeyRotation::new(keys.clone(), rows.clone(), ChangeTable, schedule)
        .expect("the default schedule");
    Instance {
        store,
        keys,
        rows,
        rotation,
    }
}

async fn wait_for_blocked_delete(pool: &PgPool) -> Result<(), TestError> {
    const LOOKS: usize = 500;
    for _ in 0..LOOKS {
        let blocked: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE 'DELETE FROM baukit_data_keys%')")
            .fetch_one(pool)
            .await?;
        if blocked {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err("the delete never waited for the writer".into())
}

async fn database() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let (fixture, pool) = postgres().await?;
    create_key_changes(&pool).await?;
    Ok((fixture, pool))
}

async fn create_key_changes(pool: &PgPool) -> Result<(), TestError> {
    sqlx::query("CREATE TABLE key_changes (id bigint GENERATED ALWAYS AS IDENTITY, version integer, change text)")
        .execute(pool)
        .await?;
    Ok(())
}

impl Instance {
    async fn rotate_to_deletion(&self) -> Result<(), ManagedKeyError> {
        self.keys.request_rotation().await?;
        for seconds in [0, FIVE_MINUTES, FIVE_MINUTES + DAY] {
            self.rotation.pass(PassTime::At(at(seconds))).await?;
        }
        Ok(())
    }

    async fn states(&self) -> Result<Vec<(i32, KeyState)>, ManagedKeyError> {
        let keys = self.store.load(&ring()).await?;
        Ok(keys.iter().map(|key| (key.version, key.state)).collect())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn instances_that_start_together_on_an_empty_ring_share_one_key() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let mut starts = tokio::task::JoinSet::new();
    for _ in 0..INSTANCES {
        let one = instance(&pool, root(1));
        starts.spawn(async move { one.rotation.start(PassTime::StoreClock).await });
    }
    while let Some(started) = starts.join_next().await {
        started??;
    }
    let changes: Vec<(i32, String)> = sqlx::query_as("SELECT version, change FROM key_changes")
        .fetch_all(&pool)
        .await?;
    assert_eq!(changes, [(1, "created".to_owned())]);
    let one = instance(&pool, root(1));
    assert_eq!(one.states().await?, [(1, KeyState::Active)]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rotation_moves_rows_to_the_new_key_and_the_new_root_key() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = instance(&pool, root(1));
    one.rotation.start(PassTime::At(at(0))).await?;
    one.keys
        .store_row(async |keys| one.rows.put("row", seal(&keys, b"secret")).await)
        .await?;
    one.rotate_to_deletion().await?;
    assert_eq!(one.states().await?, [(2, KeyState::Active)]);

    let time = PassTime::At(at(FIVE_MINUTES + DAY));
    instance(&pool, replaced_root(2, 1))
        .rotation
        .pass(time)
        .await?;
    let only_new = instance(&pool, root(2));
    let value = read(&only_new.keys, async || only_new.rows.get("row").await).await?;
    assert_eq!(value.as_deref(), Some(b"secret".as_slice()));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_foreign_key_names_itself_when_a_stale_writer_meets_a_deleted_key()
-> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = instance(&pool, root(1));
    one.rotation.start(PassTime::At(at(0))).await?;
    let stale = seal(&*one.keys.active_keys().await?, b"secret");
    one.rotate_to_deletion().await?;

    let refused = one.rows.put("row", stale).await;
    assert!(
        matches!(refused, Err(RowWriteError::KeyGone)),
        "{refused:?}"
    );
    one.keys
        .store_row(async |keys| one.rows.put("row", seal(&keys, b"secret")).await)
        .await?;
    let row = one.rows.get("row").await?.expect("row");
    assert_eq!(row.key_version, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_delete_waits_for_a_paused_writer_and_leaves_its_key() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = instance(&pool, root(1));
    one.rotation.start(PassTime::At(at(0))).await?;
    let stale = seal(&*one.keys.active_keys().await?, b"secret");
    one.keys.request_rotation().await?;
    one.rotation.pass(PassTime::At(at(0))).await?;
    one.rotation.pass(PassTime::At(at(FIVE_MINUTES))).await?;

    let mut writer = pool.begin().await?;
    one.rows.put_on(&mut writer, "row", &stale).await?;
    let store = one.store.clone();
    let delete = tokio::spawn(async move {
        let mut step = store.begin(&ring(), PassTime::StoreClock).await?;
        step.delete_key(1).await
    });
    wait_for_blocked_delete(&pool).await?;
    writer.commit().await?;
    assert_eq!(delete.await??, DeleteOutcome::InUse);

    let time = PassTime::At(at(FIVE_MINUTES + DAY));
    assert_eq!(one.rotation.pass(time).await?.resealed, 1);
    assert_eq!(one.states().await?, [(2, KeyState::Active)]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_step_has_a_limit_for_an_idle_holder_and_uses_the_database_clock() -> Result<(), TestError>
{
    let (_fixture, pool) = database().await?;
    let store = PostgresKeyRingStore::new(pool.clone());
    let mut step = store.begin(&ring(), PassTime::StoreClock).await?;
    let limit: String = sqlx::query_scalar("SHOW idle_in_transaction_session_timeout")
        .fetch_one(step.connection())
        .await?;
    assert_eq!(limit, "30s");
    let now = step.ring().await?.now;
    let seconds: i64 =
        sqlx::query_scalar("SELECT abs(extract(epoch FROM clock_timestamp())::bigint - $1)")
            .bind(now.as_second())
            .fetch_one(step.connection())
            .await?;
    assert!(seconds <= 5, "{seconds}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_migration_applies_twice_and_allows_one_active_key() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    sqlx::raw_sql(DATA_KEYS_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO baukit_key_rings (ring, root_key_since) VALUES ('credentials', now())",
    )
    .execute(&pool)
    .await?;
    let insert = "INSERT INTO baukit_data_keys (ring, version, state, wrapped_key, state_changed_at) VALUES ('credentials', $1, 'active', decode(repeat('00', 60), 'hex'), now())";
    sqlx::query(insert).bind(1).execute(&pool).await?;
    let second = sqlx::query(insert).bind(2).execute(&pool).await;
    let violated = second.expect_err("a second active key");
    let constraint = violated
        .as_database_error()
        .and_then(|error| error.constraint());
    assert_eq!(constraint, Some("baukit_data_keys_one_active"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_lookup_sees_the_keys_of_its_connection_and_takes_no_other_one() -> Result<(), TestError>
{
    let (fixture, pool) = database().await?;
    let first = instance(&pool, root(1));
    first.rotation.start(PassTime::At(at(0))).await?;
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(1))
        .connect(fixture.connection_url())
        .await?;
    let stale = instance(&single, root(1));
    stale.keys.refresh().await?;

    let mut transaction = single.begin().await?;
    let before = stale.keys.lookup_keys_on(&mut transaction).await?;
    assert_eq!(before.versions().collect::<Vec<_>>(), [1]);
    first.keys.request_rotation().await?;
    for seconds in [0, FIVE_MINUTES] {
        first.rotation.pass(PassTime::At(at(seconds))).await?;
    }
    let after = stale.keys.lookup_keys_on(&mut transaction).await?;
    assert_eq!(after.versions().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(after.active_version(), 2);
    Ok(())
}

const RESTORED: &str = "restored";
const UNOPENABLE: &str = "no root key opens version 1 of ring credentials";

impl Instance {
    async fn value(&self) -> Result<Option<Vec<u8>>, TestError> {
        Ok(read(&self.keys, async || self.rows.get("row").await).await?)
    }

    async fn failure(&self) -> Result<String, TestError> {
        match self.value().await {
            Ok(value) => Err(format!("the row opened: {}", value.is_some()).into()),
            Err(error) => Ok(error.to_string()),
        }
    }
}

async fn run_in(fixture: &PostgresTestContainer, script: &str) -> Result<(), TestError> {
    let container = fixture
        .container()
        .ok_or("the test needs its own container")?;
    let command =
        ExecCommand::new(["sh", "-ec", script]).with_cmd_ready_condition(CmdWaitFor::exit_code(0));
    container.exec(command).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_dump_from_before_a_root_key_change_needs_the_old_root_key() -> Result<(), TestError> {
    let secret = Some(b"secret".to_vec());
    // pg_dump and psql run inside the container, which the shared server does not offer.
    let (fixture, pool) = postgres_with(PostgresTestOptions::new().with_own_container()).await?;
    create_key_changes(&pool).await?;

    let first = instance(&pool, root(1));
    first.rotation.start(PassTime::At(at(0))).await?;
    first
        .keys
        .store_row(async |keys| first.rows.put("row", seal(&keys, b"secret")).await)
        .await?;
    run_in(&fixture, "pg_dump -U postgres postgres >/tmp/backup.sql").await?;

    let changed = instance(&pool, replaced_root(2, 1));
    changed.rotation.pass(PassTime::At(at(1))).await?;
    assert_eq!(instance(&pool, root(2)).value().await?, secret);

    run_in(
        &fixture,
        "createdb -U postgres restored && psql -U postgres -v ON_ERROR_STOP=1 -d restored -f /tmp/backup.sql",
    )
    .await?;
    let options = PgConnectOptions::from_str(fixture.connection_url())?.database(RESTORED);
    let restored = PgPool::connect_with(options).await?;

    let without_old_key = instance(&restored, replaced_root(3, 2));
    assert_eq!(without_old_key.failure().await?, UNOPENABLE);
    let pass = without_old_key.rotation.pass(PassTime::At(at(2))).await;
    assert!(
        matches!(&pass, Err(error) if error.to_string() == UNOPENABLE),
        "{pass:?}"
    );

    let with_old_key = instance(&restored, replaced_root(2, 1));
    assert_eq!(with_old_key.value().await?, secret);
    with_old_key.rotation.pass(PassTime::At(at(3))).await?;
    assert_eq!(instance(&restored, root(2)).value().await?, secret);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_pass_stops_when_the_change_log_hides_a_database_error() -> Result<(), TestError> {
    const PASS_LIMIT: Duration = Duration::from_secs(10);
    let (_fixture, pool) = database().await?;
    let one = instance(&pool, root(1));
    let rotation = KeyRotation::new(
        one.keys.clone(),
        one.rows.clone(),
        SilentLog,
        RotationSchedule::default(),
    )?;
    let pass = tokio::time::timeout(PASS_LIMIT, rotation.pass(PassTime::At(at(0)))).await?;
    assert!(pass.is_err());
    assert_eq!(one.states().await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_pass_does_not_count_rows_whose_reseal_was_lost() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = instance(&pool, root(1));
    one.rotation.start(PassTime::At(at(0))).await?;
    one.keys
        .store_row(async |keys| one.rows.put("row", seal(&keys, b"secret")).await)
        .await?;
    one.keys.request_rotation().await?;
    one.rotation.pass(PassTime::At(at(0))).await?;
    let rotation = KeyRotation::new(
        one.keys.clone(),
        SilentRows(one.rows.clone()),
        ChangeTable,
        RotationSchedule::default(),
    )?;
    let pass = rotation.pass(PassTime::At(at(FIVE_MINUTES))).await;
    let row = one.rows.get("row").await?.ok_or("the row is gone")?;
    assert_eq!(row.key_version, 1);
    assert!(pass.is_err(), "{pass:?}");
    Ok(())
}

/// How a hook ends the transaction of the step.
#[derive(Clone, Copy, Debug)]
enum End {
    /// Drops a nested `begin` before its answer, as a timeout does. sqlx then rolls back twice.
    DroppedBegin,
    Sql(&'static str),
}

const ROLLED_BACK: [End; 3] = [
    End::DroppedBegin,
    End::Sql("ROLLBACK"),
    End::Sql("ROLLBACK; BEGIN"),
];

struct Once {
    end: End,
    calls_before: AtomicUsize,
}

impl Once {
    const fn on_call(call: usize, end: End) -> Self {
        Self {
            end,
            calls_before: AtomicUsize::new(call),
        }
    }

    async fn end(&self, step: &mut PostgresKeyRingStep) -> Result<(), ManagedKeyError> {
        if self.calls_before.fetch_sub(1, Ordering::SeqCst) != 1 {
            return Ok(());
        }
        match self.end {
            End::DroppedBegin => {
                let mut context = Context::from_waker(Waker::noop());
                while let Poll::Ready(answered) = pin!(step.connection().begin()).poll(&mut context)
                {
                    assert!(answered.is_ok());
                }
            }
            End::Sql(sql) => {
                sqlx::raw_sql(sql).execute(step.connection()).await?;
            }
        }
        Ok(())
    }
}

/// The names of the hooks that a warning blames.
fn blamed(capture: &TraceCapture) -> Vec<String> {
    capture
        .log_lines()
        .iter()
        .filter_map(|line| Some(line.get("hook")?.as_str()?.to_owned()))
        .collect()
}

struct EndingLog(Once);

impl KeyChangeLog<PostgresKeyRingStep> for EndingLog {
    async fn record(
        &self,
        step: &mut PostgresKeyRingStep,
        change: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        ChangeTable.record(step, change).await?;
        self.0.end(step).await
    }
}

struct EndingRows {
    inner: PostgresRows,
    once: Once,
}

impl SealedRows<PostgresKeyRingStep> for EndingRows {
    type Cursor = String;

    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        let counted = self.inner.count_by_version(step).await?;
        self.once.end(step).await?;
        Ok(counted)
    }

    async fn reseal(
        &self,
        step: &mut PostgresKeyRingStep,
        keys: &RingKeys,
        after: Option<&String>,
        limit: u32,
    ) -> Result<ResealBatch<String>, ManagedKeyError> {
        self.inner.reseal(step, keys, after, limit).await
    }
}

async fn logged(pool: &PgPool) -> Result<Vec<(i32, String)>, sqlx::Error> {
    sqlx::query_as("SELECT version, change FROM key_changes ORDER BY version, change")
        .fetch_all(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn no_change_is_logged_when_the_change_log_ended_the_step() -> Result<(), TestError> {
    for (call, end) in [1, 2]
        .into_iter()
        .flat_map(|call| ROLLED_BACK.map(|end| (call, end)))
    {
        let (_fixture, pool) = database().await?;
        let one = instance(&pool, root(1));
        one.rotation.start(PassTime::At(at(0))).await?;
        one.keys.request_rotation().await?;
        one.rotation.pass(PassTime::At(at(0))).await?;
        let before = logged(&pool).await?;
        let rotation = KeyRotation::new(
            one.keys.clone(),
            one.rows.clone(),
            EndingLog(Once::on_call(call, end)),
            RotationSchedule::default(),
        )?;
        let time = PassTime::At(at(FIVE_MINUTES));
        let pass = rotation.pass(time).await;
        assert_eq!(logged(&pool).await?, before, "answered {pass:?}");
        assert!(pass.is_err(), "{pass:?}");
        assert_eq!(rotation.pass(time).await?.changes.len(), 2);
        assert_eq!(logged(&pool).await?.len(), before.len() + 2);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn no_key_is_deleted_when_the_row_count_ended_the_step() -> Result<(), TestError> {
    for end in ROLLED_BACK {
        let (_fixture, pool) = database().await?;
        let one = instance(&pool, root(1));
        one.rotation.start(PassTime::At(at(0))).await?;
        one.keys.request_rotation().await?;
        for seconds in [0, FIVE_MINUTES] {
            one.rotation.pass(PassTime::At(at(seconds))).await?;
        }
        let both = [(1, KeyState::Retiring), (2, KeyState::Active)];
        assert_eq!(one.states().await?, both);
        let rotation = KeyRotation::new(
            one.keys.clone(),
            EndingRows {
                inner: one.rows.clone(),
                once: Once::on_call(1, end),
            },
            ChangeTable,
            RotationSchedule::default(),
        )?;
        let time = PassTime::At(at(FIVE_MINUTES + DAY));
        let capture = TraceCapture::install();
        let pass = rotation.pass(time).await;
        assert_eq!(blamed(&capture), ["SealedRows::count_by_version"]);
        assert_eq!(one.states().await?, both, "answered {pass:?}");
        assert!(pass.is_err(), "{pass:?}");
        rotation.pass(time).await?;
        assert_eq!(one.states().await?, [(2, KeyState::Active)]);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_step_that_the_change_log_committed_is_not_reported() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = instance(&pool, root(1));
    one.rotation.start(PassTime::At(at(0))).await?;
    one.keys.request_rotation().await?;
    let before = logged(&pool).await?.len();
    let rotation = KeyRotation::new(
        one.keys.clone(),
        one.rows.clone(),
        EndingLog(Once::on_call(1, End::Sql("COMMIT"))),
        RotationSchedule::default(),
    )?;
    let pass = rotation.pass(PassTime::At(at(0))).await;
    assert!(pass.is_err(), "{pass:?}");
    assert_eq!(
        logged(&pool).await?.len(),
        before + 1,
        "the COMMIT of the hook is durable"
    );
    rotation.pass(PassTime::At(at(0))).await?;
    assert_eq!(
        logged(&pool).await?.len(),
        before + 1,
        "the next pass repeats nothing"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_read_of_the_keys_without_an_answer_fails_and_gives_its_place_back()
-> Result<(), TestError> {
    let (database, holder) = postgres().await?;
    create_key_changes(&holder).await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(database.connection_url())
        .await?;
    let instance = instance(&pool, root(1));
    instance.rotation.start(PassTime::StoreClock).await?;
    let mut locked = holder.begin().await?;
    sqlx::query("LOCK TABLE baukit_data_keys")
        .execute(&mut *locked)
        .await?;

    let dropped = tokio::time::timeout(Duration::from_secs(1), instance.keys.refresh()).await;
    assert!(dropped.is_err());
    let next = tokio::time::timeout(Duration::from_secs(20), pool.acquire()).await;
    drop(next.map_err(|_| "the dropped read kept its place in the pool")??);

    let unread = tokio::time::timeout(Duration::from_secs(30), instance.keys.refresh()).await?;
    assert!(matches!(unread, Err(ManagedKeyError::Storage(_))));
    let next = tokio::time::timeout(Duration::from_secs(20), pool.acquire()).await;
    next.map_err(|_| "the read kept its place in the pool")??;
    locked.rollback().await?;
    instance.keys.refresh().await?;
    Ok(())
}
