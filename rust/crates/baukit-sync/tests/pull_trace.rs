#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! P-11 in model shape: the SyncPull trace test.
//!
//! The machine takes only the steps `models/SyncPull` has: one-row writes,
//! two live rows stamped with one revision, tombstone purges, and pulls with a
//! page size of 1 at READ COMMITTED or REPEATABLE READ, with a writer that may
//! commit between the two table reads. It assembles the pull the way the crate
//! README describes (`open_pull_window`, one windowed query per table,
//! `merge_pull_page`) and logs each committed step. With `BAUKIT_TRACE_DIR`
//! set, every seed writes `SyncPull/pull_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `SyncPullTrace.tla`.
//!
//! Row ids are `Uuid::from_u128(2k + t)` for the k-th new row of table index
//! `t`, so the trace's row number follows the id order the queries sort by and
//! its parity names the table. Table `notes` is the model's table 1, `tags`
//! table 2.
use std::{
    collections::BTreeMap,
    error::Error,
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
};

use baukit_sync::{
    horizon::PullCursorError,
    pull::{PullCursor, PullWindow, merge_pull_page, open_pull_window},
    purge::{PullGuardError, TombstoneTable, purge_tombstones},
};
use baukit_test::PostgresTestContainer;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const MODEL: &str = "SyncPull";
const TABLES: [&str; 2] = ["notes", "tags"];
const PAGE: NonZeroUsize = NonZeroUsize::MIN;
const PURGE_LIMIT: NonZeroU32 = NonZeroU32::new(50).expect("fifty is not zero");
const SEEDS: u64 = 8;
/// `RowBound` in `SyncPullTrace.tla`: every row number stays below it.
const ROW_BOUND: u128 = 512;
const STEPS: usize = 40;
/// `NoPass` in `SyncPull.tla`: the page returned no `horizonRevision`.
const NO_PASS: i64 = -1;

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
struct Write {
    table: usize,
    id: Uuid,
    value: i64,
    deleted: bool,
    old: bool,
}

#[derive(Clone, Debug)]
struct Row {
    revision: i64,
    id: Uuid,
    value: i64,
    deleted: bool,
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_trace_replica_matches_reference() -> Result<(), TestError> {
    let (_fixture, pool) = fixture().await?;
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("pull_trace", seed)?);
        Machine::new(&pool, seed, &sink).await?.run().await?;
        sink.finish().await?;
    }
    Ok(())
}

struct Machine<'a> {
    pool: &'a PgPool,
    sink: &'a SelectedTraceSink,
    random: Random,
    owner: Uuid,
    ids: Vec<(usize, Uuid)>,
    next_id: u128,
    reference: BTreeMap<Uuid, i64>,
    replica: BTreeMap<Uuid, i64>,
    cursor: PullCursor,
    pass_horizon: Option<i64>,
    next_value: i64,
}

/// A served page: rows, the cursor and pass horizon to send next, and `more`.
struct Served {
    rows: Vec<Row>,
    next: PullCursor,
    pass_horizon: Option<i64>,
    more: bool,
}

impl<'a> Machine<'a> {
    async fn new(
        pool: &'a PgPool,
        seed: u64,
        sink: &'a SelectedTraceSink,
    ) -> Result<Self, TestError> {
        Ok(Self {
            pool,
            sink,
            random: Random(seed),
            owner: create_owner(pool).await?,
            ids: Vec::new(),
            next_id: 0,
            reference: BTreeMap::new(),
            replica: BTreeMap::new(),
            cursor: PullCursor::START,
            pass_horizon: None,
            next_value: 0,
        })
    }

    async fn run(mut self) -> Result<(), TestError> {
        for _ in 0..STEPS {
            match self.random.below(10) {
                0..=4 => {
                    let writes = self.writes();
                    self.write(&writes).await?;
                }
                5 => self.purge().await?,
                _ => {
                    self.full_pull().await?;
                    assert_eq!(self.replica, self.reference, "seed {}", self.random.0);
                }
            }
        }
        self.full_pull().await?;
        assert_eq!(self.replica, self.reference);
        Ok(())
    }

    /// One row (live or a tombstone), or two distinct live rows: the model's
    /// `WriteOne` and `WriteSameRev`.
    fn writes(&mut self) -> Vec<Write> {
        let pick = |machine: &mut Self| {
            if !machine.ids.is_empty() && machine.random.below(2) == 0 {
                return machine.ids[machine.random.below(machine.ids.len())];
            }
            machine.next_id += 1;
            let table = machine.random.below(TABLES.len());
            let id = Uuid::from_u128(2 * machine.next_id + u128::from(table == 1));
            let fresh = (table, id);
            machine.ids.push(fresh);
            fresh
        };
        let first = pick(self);
        let second = (self.random.below(2) == 0).then(|| pick(self));
        let mut writes = vec![self.new_write(first)];
        match second {
            Some(second) if second.1 != first.1 => {
                writes[0].deleted = false;
                writes[0].old = false;
                let mut other = self.new_write(second);
                other.deleted = false;
                other.old = false;
                writes.push(other);
                writes.sort_by_key(|write| write.id);
            }
            _ => {}
        }
        writes
    }

    fn new_write(&mut self, (table, id): (usize, Uuid)) -> Write {
        self.next_value += 1;
        let deleted = self.random.below(4) == 0;
        Write {
            table,
            id,
            value: self.next_value,
            deleted,
            old: deleted && self.random.below(2) == 0,
        }
    }

    async fn write(&mut self, writes: &[Write]) -> Result<(), TestError> {
        let revision = write(self.pool, self.owner, writes).await?;
        record(&mut self.reference, writes);
        let counter = revision;
        match writes {
            [one] => {
                let (row, table, live) =
                    (row_number(one.id)?, model_table(one.table)?, !one.deleted);
                trace_event!(self.sink, model: MODEL, node: "writer", event: "WriteOne",
                    args: { live: live, row: row, table: table },
                    state: { counter: counter });
            }
            [first, second] => {
                let (row1, row2) = (row_number(first.id)?, row_number(second.id)?);
                let (table1, table2) = (model_table(first.table)?, model_table(second.table)?);
                trace_event!(self.sink, model: MODEL, node: "writer", event: "WriteSameRev",
                    args: { row1: row1, row2: row2, table1: table1, table2: table2 },
                    state: { counter: counter });
            }
            _ => return Err("a model write stamps one or two rows".into()),
        }
        Ok(())
    }

    /// `purge_tombstones`, logged as one `Purge` per tombstone of this owner it
    /// removed, with the horizon it left on the last one.
    async fn purge(&self) -> Result<(), TestError> {
        let before = tombstones(self.pool, self.owner).await?;
        let cutoff = Timestamp::now() - SignedDuration::from_hours(24);
        purge_tombstones(self.pool, &PURGEABLE, cutoff, PURGE_LIMIT).await?;
        let after = tombstones(self.pool, self.owner).await?;
        let purged: Vec<Uuid> = before
            .into_iter()
            .filter(|id| !after.contains(id))
            .collect();
        let horizon = horizon(self.pool, self.owner).await?;
        for (index, id) in purged.iter().enumerate() {
            let row = row_number(*id)?;
            if index + 1 == purged.len() {
                trace_event!(self.sink, model: MODEL, node: "purger", event: "Purge",
                    args: { row: row }, state: { horizon: horizon });
            } else {
                trace_event!(self.sink, model: MODEL, node: "purger", event: "Purge",
                    args: { row: row }, state: {});
            }
        }
        Ok(())
    }

    async fn full_pull(&mut self) -> Result<(), TestError> {
        let repeatable = self.random.below(2) == 0;
        loop {
            let concurrent = (self.random.below(3) == 0).then(|| self.writes());
            let page = self.pull(repeatable, concurrent.as_deref()).await?;
            let Some(page) = page else {
                self.replica.clear();
                self.cursor = PullCursor::START;
                self.pass_horizon = None;
                continue;
            };
            for row in &page.rows {
                apply_row(&mut self.replica, row);
            }
            self.cursor = page.next;
            self.pass_horizon = page.pass_horizon;
            if !page.more && concurrent.is_none() {
                return Ok(());
            }
        }
    }

    /// One pull transaction; `concurrent` commits from another connection
    /// between the two table reads. `None` is a resync.
    async fn pull(
        &mut self,
        repeatable: bool,
        concurrent: Option<&[Write]>,
    ) -> Result<Option<Served>, TestError> {
        let isolation = if repeatable { "RR" } else { "RC" };
        let mut transaction = self.pool.begin().await?;
        if repeatable {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *transaction)
                .await?;
        }
        let window =
            match open_pull_window(&mut transaction, self.owner, self.cursor, self.pass_horizon)
                .await
            {
                Ok(window) => window,
                Err(PullGuardError::Cursor(PullCursorError::ResyncRequired { .. })) => {
                    transaction.rollback().await?;
                    trace_event!(self.sink, model: MODEL, node: "client", event: "Begin",
                    args: { isolation: isolation, resync: true }, state: {});
                    if let Some(writes) = concurrent {
                        self.write(writes).await?;
                    }
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            };
        let hi = window.hi;
        trace_event!(self.sink, model: MODEL, node: "client", event: "Begin",
            args: { isolation: isolation, resync: false }, state: { hi: hi });
        let mut per_table = Vec::new();
        for (index, table) in TABLES.iter().enumerate() {
            if index == 1
                && let Some(writes) = concurrent
            {
                self.write(writes).await?;
            }
            let rows = read_table(&mut transaction, self.owner, table, &window).await?;
            self.trace_read(index, rows.first()).await?;
            per_table.push(rows);
        }
        transaction.commit().await?;
        let page = merge_pull_page(&window, per_table, PAGE, |row: &Row| {
            PullCursor::after_row(row.revision, row.id)
        });
        let pass_horizon = window.pass_horizon(&page.next);
        let cursor_rev = page.next.revision;
        let pass = pass_horizon.unwrap_or(NO_PASS);
        if page.more {
            let cursor_row = row_number(page.next.id)?;
            trace_event!(self.sink, model: MODEL, node: "client", event: "Finish",
                args: { drained: false },
                state: { cursor_rev: cursor_rev, cursor_row: cursor_row, pass: pass });
        } else {
            trace_event!(self.sink, model: MODEL, node: "client", event: "Finish",
                args: { drained: true }, state: { cursor_rev: cursor_rev, pass: pass });
        }
        Ok(Some(Served {
            rows: page.rows,
            next: page.next,
            pass_horizon,
            more: page.more,
        }))
    }

    async fn trace_read(&self, index: usize, row: Option<&Row>) -> Result<(), TestError> {
        let table = model_table(index)?;
        match row {
            Some(row) => {
                let (number, rev, live) = (row_number(row.id)?, row.revision, !row.deleted);
                trace_event!(self.sink, model: MODEL, node: "client", event: "ReadTable",
                    args: { row: number, table: table }, state: { live: live, rev: rev });
            }
            None => {
                trace_event!(self.sink, model: MODEL, node: "client", event: "ReadTable",
                    args: { row: 0, table: table }, state: {});
            }
        }
        Ok(())
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}

fn row_number(id: Uuid) -> Result<i64, TestError> {
    let row = id.as_u128();
    if row >= ROW_BOUND {
        return Err(format!("row number {row} is not below RowBound {ROW_BOUND}").into());
    }
    Ok(i64::try_from(row)?)
}

fn model_table(index: usize) -> Result<i64, TestError> {
    Ok(i64::try_from(index)? + 1)
}

fn record(reference: &mut BTreeMap<Uuid, i64>, writes: &[Write]) {
    for write in writes {
        if write.deleted {
            reference.remove(&write.id);
        } else {
            reference.insert(write.id, write.value);
        }
    }
}

fn apply_row(replica: &mut BTreeMap<Uuid, i64>, row: &Row) {
    if row.deleted {
        replica.remove(&row.id);
    } else {
        replica.insert(row.id, row.value);
    }
}

async fn write(pool: &PgPool, owner: Uuid, writes: &[Write]) -> Result<i64, TestError> {
    let mut transaction = pool.begin().await?;
    let revision = baukit_sync::next_revision(&mut transaction, owner).await?;
    for write in writes {
        upsert(&mut transaction, owner, revision, write).await?;
    }
    transaction.commit().await?;
    Ok(revision)
}

async fn upsert(
    transaction: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    revision: i64,
    write: &Write,
) -> Result<(), TestError> {
    let deleted_at = write.deleted.then(|| {
        let age = if write.old { 48 } else { 0 };
        (Timestamp::now() - SignedDuration::from_hours(age)).to_sqlx()
    });
    let sql = format!(
        "INSERT INTO {table} (owner_id, id, value, deleted_at, revision) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (owner_id, id) DO UPDATE
         SET value = EXCLUDED.value, deleted_at = EXCLUDED.deleted_at, revision = EXCLUDED.revision",
        table = TABLES[write.table]
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(owner)
        .bind(write.id)
        .bind(write.value)
        .bind(deleted_at)
        .bind(revision)
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

async fn read_table(
    transaction: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    table: &'static str,
    window: &PullWindow,
) -> Result<Vec<Row>, TestError> {
    let sql = format!(
        "SELECT revision, id, value, deleted_at IS NOT NULL FROM {table}
         WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
         ORDER BY revision, id LIMIT $5"
    );
    let limit = i64::try_from(PAGE.get())?;
    let rows: Vec<(i64, Uuid, i64, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(owner)
        .bind(window.hi)
        .bind(window.after.revision)
        .bind(window.after.id)
        .bind(limit)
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

/// This owner's tombstones in both tables, in revision and id order.
async fn tombstones(pool: &PgPool, owner: Uuid) -> Result<Vec<Uuid>, TestError> {
    let ids = sqlx::query_scalar(
        "SELECT id FROM (
             SELECT id, revision FROM notes WHERE owner_id = $1 AND deleted_at IS NOT NULL
             UNION ALL
             SELECT id, revision FROM tags WHERE owner_id = $1 AND deleted_at IS NOT NULL
         ) t ORDER BY revision, id",
    )
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(ids)
}

async fn horizon(pool: &PgPool, owner: Uuid) -> Result<i64, TestError> {
    let horizon: Option<i64> =
        sqlx::query_scalar("SELECT horizon_revision FROM sync_purge_horizons WHERE owner_id = $1")
            .bind(owner)
            .fetch_optional(pool)
            .await?;
    Ok(horizon.unwrap_or(0))
}

async fn create_owner(pool: &PgPool) -> Result<Uuid, TestError> {
    let owner = Uuid::new_v4();
    let mut transaction = pool.begin().await?;
    baukit_sync::ensure_owner(&mut transaction, owner).await?;
    transaction.commit().await?;
    Ok(owner)
}

async fn fixture() -> Result<(PostgresTestContainer, PgPool), TestError> {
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
             );
             CREATE INDEX {table}_sync_idx ON {table} (owner_id, revision, id);"
        )))
        .execute(&pool)
        .await?;
    }
    Ok((fixture, pool))
}
