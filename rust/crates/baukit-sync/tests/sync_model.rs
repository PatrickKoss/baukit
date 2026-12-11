#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! SyncPull as a proptest state machine on PostgreSQL.
//!
//! The reference model is the set of live rows with their values. Each
//! transition is a write of one row (live or an old tombstone), a tombstone
//! purge, or a full pull by the one device at READ COMMITTED or REPEATABLE
//! READ, paging 1 or 3 rows per table query. The pull runs the crate's steps
//! (`open_pull_window`, a windowed query per table, `merge_pull_page`) until
//! no page says `more`, restarting from the start on a resync, and the
//! device's replica must then equal the model. A failure shrinks to the
//! shortest sequence that leaves the replica wrong.
//!
//! With `BAUKIT_TRACE_DIR` set, every case writes
//! `SyncPull/sync_model-<case>.ndjson` for `models/trace-check.sh`. Ids are
//! handed out in increasing order, as the trace needs. Table `notes` is the
//! model's table 1, `tags` table 2.
use std::{
    cell::Cell,
    collections::BTreeMap,
    error::Error,
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
};

use baukit_sync::{
    horizon::PullCursorError,
    pull::{PullCursor, merge_pull_page},
    purge::{PullGuardError, TombstoneTable},
    trace::{PullIsolation, SyncTrace, TracedRow},
};
use baukit_trace::{SelectedTraceSink, TraceRun};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use proptest::{
    prelude::*,
    test_runner::{Config, TestCaseError, TestError as RunError, TestRunner},
};
use proptest_state_machine::ReferenceStateMachine;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const TABLES: [&str; 2] = ["notes", "tags"];
const ROWS: usize = 6;
const STEPS: usize = 40;
const CASES: u32 = 24;
const PURGE_LIMIT: NonZeroU32 = NonZeroU32::new(50).expect("fifty is not zero");

const PURGEABLE: [TombstoneTable; 2] = [
    TombstoneTable::new(
        "notes",
        "SELECT id, owner_id, revision FROM notes WHERE deleted_at < $1 ORDER BY deleted_at, id LIMIT $2 FOR UPDATE SKIP LOCKED",
        "DELETE FROM notes n USING UNNEST($1::uuid[], $2::uuid[]) AS p (id, owner_id) WHERE n.id = p.id AND n.owner_id = p.owner_id",
    ),
    TombstoneTable::new(
        "tags",
        "SELECT id, owner_id, revision FROM tags WHERE deleted_at < $1 ORDER BY deleted_at, id LIMIT $2 FOR UPDATE SKIP LOCKED",
        "DELETE FROM tags t USING UNNEST($1::uuid[], $2::uuid[]) AS p (id, owner_id) WHERE t.id = p.id AND t.owner_id = p.owner_id",
    ),
];

#[derive(Clone, Copy, Debug)]
enum Transition {
    /// Writes row `slot` (a new row when `slot` is the next unused one).
    Write {
        slot: usize,
        deleted: bool,
    },
    Purge,
    Pull {
        page: usize,
        repeatable: bool,
    },
}

#[derive(Clone, Debug, Default)]
struct Model {
    created: usize,
    writes: i64,
    live: BTreeMap<usize, i64>,
}

struct Pulls;

impl ReferenceStateMachine for Pulls {
    type State = Model;
    type Transition = Transition;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model::default()).boxed()
    }

    fn transitions(_: &Model) -> BoxedStrategy<Transition> {
        prop_oneof![
            5 => (0..ROWS, prop::bool::weighted(0.3))
                .prop_map(|(slot, deleted)| Transition::Write { slot, deleted }),
            1 => Just(Transition::Purge),
            3 => (prop_oneof![Just(1_usize), Just(3)], any::<bool>())
                .prop_map(|(page, repeatable)| Transition::Pull { page, repeatable }),
        ]
        .boxed()
    }

    fn preconditions(model: &Model, transition: &Transition) -> bool {
        match transition {
            Transition::Write { slot, .. } => *slot <= model.created,
            Transition::Purge | Transition::Pull { .. } => true,
        }
    }

    fn apply(mut model: Model, transition: &Transition) -> Model {
        if let Transition::Write { slot, deleted } = *transition {
            model.created = model.created.max(slot + 1);
            model.writes += 1;
            if deleted {
                model.live.remove(&slot);
            } else {
                model.live.insert(slot, model.writes);
            }
        }
        model
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_matches_the_model() -> Result<(), TestError> {
    let (_fixture, pool) = fixture().await?;
    let handle = tokio::runtime::Handle::current();
    let outcome = tokio::task::spawn_blocking(move || {
        let case = Cell::new(0_u64);
        let mut runner = TestRunner::new(Config {
            cases: CASES,
            failure_persistence: None,
            ..Config::default()
        });
        runner
            .run(
                &Pulls::sequential_strategy(1..=STEPS),
                |(model, transitions, seen)| {
                    case.set(case.get() + 1);
                    handle.block_on(run_case(&pool, case.get(), model, &transitions, seen))
                },
            )
            .map_err(|error| match error {
                RunError::Fail(reason, (_, transitions, _)) => {
                    format!("{reason}\nminimal sequence: {transitions:?}")
                }
                RunError::Abort(reason) => reason.to_string(),
            })
    })
    .await?;
    outcome.map_err(Into::into)
}

async fn run_case(
    pool: &PgPool,
    case: u64,
    mut model: Model,
    transitions: &[Transition],
    seen: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
) -> Result<(), TestCaseError> {
    let trace = SyncTrace::from_sink(SelectedTraceSink::from_env(
        TraceRun::new("sync_model", case).map_err(fail)?,
    ));
    let mut device = Device::new(pool, trace.clone()).await.map_err(fail)?;
    for (step, transition) in transitions.iter().enumerate() {
        if let Some(seen) = &seen {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        model = Pulls::apply(model, transition);
        device
            .step(*transition, &model)
            .await
            .map_err(|error| fail(format!("step {step} {transition:?}: {error}")))?;
    }
    trace.finish().await.map_err(fail)
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}

struct Row {
    revision: i64,
    id: Uuid,
    value: i64,
    deleted: bool,
}

struct Device<'a> {
    pool: &'a PgPool,
    trace: SyncTrace,
    owner: Uuid,
    replica: BTreeMap<Uuid, i64>,
    cursor: PullCursor,
    pass_horizon: Option<i64>,
}

impl<'a> Device<'a> {
    async fn new(pool: &'a PgPool, trace: SyncTrace) -> Result<Self, TestError> {
        let owner = Uuid::new_v4();
        let mut transaction = pool.begin().await?;
        baukit_sync::ensure_owner(&mut transaction, owner).await?;
        transaction.commit().await?;
        Ok(Self {
            pool,
            trace,
            owner,
            replica: BTreeMap::new(),
            cursor: PullCursor::START,
            pass_horizon: None,
        })
    }

    async fn step(&mut self, transition: Transition, model: &Model) -> Result<(), TestError> {
        match transition {
            Transition::Write { slot, deleted } => self.write(slot, deleted, model.writes).await,
            Transition::Purge => {
                let cutoff = Timestamp::now() - SignedDuration::from_hours(24);
                self.trace
                    .purge_tombstones(self.pool, &PURGEABLE, cutoff, PURGE_LIMIT)
                    .await?;
                Ok(())
            }
            Transition::Pull { page, repeatable } => {
                self.full_pull(NonZeroUsize::try_from(page)?, repeatable)
                    .await?;
                let expected: BTreeMap<Uuid, i64> = model
                    .live
                    .iter()
                    .map(|(slot, value)| (id(*slot), *value))
                    .collect();
                if self.replica != expected {
                    return Err(format!("replica {:?}, model {expected:?}", self.replica).into());
                }
                Ok(())
            }
        }
    }

    async fn write(&self, slot: usize, deleted: bool, value: i64) -> Result<(), TestError> {
        let table = slot % TABLES.len();
        let deleted_at =
            deleted.then(|| (Timestamp::now() - SignedDuration::from_hours(48)).to_sqlx());
        let mut transaction = self.pool.begin().await?;
        let revision = baukit_sync::next_revision(&mut transaction, self.owner).await?;
        let sql = format!(
            "INSERT INTO {} (owner_id, id, value, deleted_at, revision) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (owner_id, id) DO UPDATE
             SET value = EXCLUDED.value, deleted_at = EXCLUDED.deleted_at, revision = EXCLUDED.revision",
            TABLES.get(table).ok_or("no such table")?
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.owner)
            .bind(id(slot))
            .bind(value)
            .bind(deleted_at)
            .bind(revision)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        let row = TracedRow {
            table,
            id: id(slot),
            live: !deleted,
        };
        self.trace
            .committed_write(self.owner, revision, &[row])
            .await;
        Ok(())
    }

    async fn full_pull(&mut self, page: NonZeroUsize, repeatable: bool) -> Result<(), TestError> {
        loop {
            match self.pull(page, repeatable).await? {
                None => {
                    self.replica.clear();
                    self.cursor = PullCursor::START;
                    self.pass_horizon = None;
                }
                Some(false) => return Ok(()),
                Some(true) => {}
            }
        }
    }

    /// One pull transaction. `None` is a resync, otherwise whether there is more.
    async fn pull(
        &mut self,
        page: NonZeroUsize,
        repeatable: bool,
    ) -> Result<Option<bool>, TestError> {
        let isolation = if repeatable {
            PullIsolation::RepeatableRead
        } else {
            PullIsolation::ReadCommitted
        };
        let mut transaction = self.pool.begin().await?;
        if repeatable {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *transaction)
                .await?;
        }
        let window = match self
            .trace
            .open_pull_window(
                &mut transaction,
                self.owner,
                self.cursor,
                self.pass_horizon,
                isolation,
            )
            .await
        {
            Ok(window) => window,
            Err(PullGuardError::Cursor(PullCursorError::ResyncRequired { .. })) => {
                transaction.rollback().await?;
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        let mut per_table = Vec::new();
        for (index, table) in TABLES.iter().enumerate() {
            let rows = read_table(&mut transaction, self.owner, table, &window, page).await?;
            let traced: Vec<(TracedRow, i64)> = rows
                .iter()
                .map(|row| {
                    let traced = TracedRow {
                        table: index,
                        id: row.id,
                        live: !row.deleted,
                    };
                    (traced, row.revision)
                })
                .collect();
            self.trace
                .table_read(self.owner, index, page, &traced)
                .await;
            per_table.push(rows);
        }
        transaction.commit().await?;
        let served = merge_pull_page(&window, per_table, page, |row: &Row| {
            PullCursor::after_row(row.revision, row.id)
        });
        self.pass_horizon = window.pass_horizon(&served.next);
        self.trace
            .page_served(self.owner, &window, &served.next, served.more)
            .await;
        for row in &served.rows {
            if row.deleted {
                self.replica.remove(&row.id);
            } else {
                self.replica.insert(row.id, row.value);
            }
        }
        self.cursor = served.next;
        Ok(Some(served.more))
    }
}

/// Ids grow with the slot, so the trace numbers rows in id order.
fn id(slot: usize) -> Uuid {
    Uuid::from_u128(u128::try_from(slot).unwrap_or(u128::MAX) + 1)
}

async fn read_table(
    transaction: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    table: &'static str,
    window: &baukit_sync::pull::PullWindow,
    page: NonZeroUsize,
) -> Result<Vec<Row>, TestError> {
    let sql = format!(
        "SELECT revision, id, value, deleted_at IS NOT NULL FROM {table}
         WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
         ORDER BY revision, id LIMIT $5"
    );
    let rows: Vec<(i64, Uuid, i64, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(owner)
        .bind(window.hi)
        .bind(window.after.revision)
        .bind(window.after.id)
        .bind(i64::try_from(page.get())?)
        .fetch_all(&mut **transaction)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(revision, id, value, deleted)| Row {
            revision,
            id,
            value,
            deleted,
        })
        .collect())
}

async fn fixture() -> Result<(baukit_test::PostgresTestContainer, PgPool), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    for table in TABLES {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE {table} (
                 owner_id UUID NOT NULL REFERENCES sync_revisions (owner_id) ON DELETE CASCADE,
                 id UUID NOT NULL,
                 value BIGINT NOT NULL,
                 deleted_at TIMESTAMPTZ,
                 revision BIGINT NOT NULL,
                 PRIMARY KEY (owner_id, id)
             );"
        )))
        .execute(&pool)
        .await?;
    }
    Ok((fixture, pool))
}
