#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! The SyncPull trace test. `pull_window.rs` holds P-11 itself.
//!
//! The machine takes only the steps `models/SyncPull` has: one-row writes,
//! two live rows stamped with one revision, tombstone purges, and pulls with a
//! page size of 1, 3 or 50 at READ COMMITTED or REPEATABLE READ, with a writer that may
//! commit between the two table reads. It assembles the pull the way the crate
//! README describes (`open_pull_window`, one windowed query per table,
//! `merge_pull_page`) and logs each committed step. With `BAUKIT_TRACE_DIR`
//! set, every seed writes `SyncPull/pull_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `SyncPullTrace.tla`.
//!
//! Every step goes through `baukit_sync::trace::SyncTrace`, which writes the
//! lines and numbers rows in id order. One run uses small sequential ids, the
//! other UUIDv7 ids as products create them. Two more runs page 3 and 50 rows
//! per table query, as `pull_trace_page3` and `pull_trace_page50`. `pull_two_devices` pulls
//! for two devices of one owner, each with its own cursor and replica; their lines name the
//! device in `args.client`, and `SyncPullTrace.project` checks each device as the model's one
//! client. `pull_failures` fails some pulls before a table query and logs
//! `Abort`, as a pull does when its database goes away mid-pull. `pull_erase` deletes the
//! owner's rows between pulls and logs `Erase`. `pull_revisions` takes up to three revisions in
//! one write transaction and logs `WriteRevs`. Table `notes`
//! is the model's table 1, `tags` table 2.
use std::{
    collections::BTreeMap,
    error::Error,
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
};

use baukit_sync::{
    horizon::PullCursorError,
    pull::{PullCursor, PullWindow, merge_pull_page},
    purge::{PullGuardError, TombstoneTable},
    trace::{PullIsolation, RevisionWrite, SyncTrace, TracedRow},
};
use baukit_test::PostgresTestContainer;
use baukit_trace::{SelectedTraceSink, TraceRun};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const TABLES: [&str; 2] = ["notes", "tags"];
const PAGE: NonZeroUsize = NonZeroUsize::MIN;
const PAGE_3: NonZeroUsize = NonZeroUsize::new(3).expect("three is not zero");
const PAGE_50: NonZeroUsize = NonZeroUsize::new(50).expect("fifty is not zero");
const PURGE_LIMIT: NonZeroU32 = NonZeroU32::new(50).expect("fifty is not zero");
const SEEDS: u64 = 8;
const FAILURE_ODDS: usize = 4;
const ERASE_ODDS: usize = 8;
const STEPS: usize = 40;
const MOST_REVISIONS: usize = 3;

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
    run_seeds("pull_trace", Ids::Sequential, PAGE).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_trace_pages_of_three_match_the_model() -> Result<(), TestError> {
    run_seeds("pull_trace_page3", Ids::Sequential, PAGE_3).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_trace_pages_of_fifty_match_the_model() -> Result<(), TestError> {
    run_seeds("pull_trace_page50", Ids::Sequential, PAGE_50).await
}

/// The same machine with UUIDv7 row ids: the trace numbers rows the way it
/// does for a product.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_v7_ids_trace_matches_the_model() -> Result<(), TestError> {
    run_seeds("pull_v7", Ids::V7, PAGE).await
}

/// A pull may fail before either table query, as on a database that goes away
/// mid-pull. It logs `Abort`, rolls back, and the client pulls again from the
/// cursor it kept.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_trace_failed_pulls_match_the_model() -> Result<(), TestError> {
    let (_fixture, pool) = fixture().await?;
    for seed in 1..=SEEDS {
        let run = TraceRun::new("pull_failures", seed)?;
        let trace = SyncTrace::from_sink(SelectedTraceSink::from_env(run));
        let mut machine = Machine::new(&pool, seed, &trace, Ids::V7, PAGE_3, &[]).await?;
        machine.failures = true;
        machine.run().await?;
        trace.finish().await?;
    }
    Ok(())
}

/// An erase deletes every row of the owner without a tombstone, so the device
/// must resync before its replica matches again.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_trace_erases_match_the_model() -> Result<(), TestError> {
    let (_fixture, pool) = fixture().await?;
    for seed in 1..=SEEDS {
        let run = TraceRun::new("pull_erase", seed)?;
        let trace = SyncTrace::from_sink(SelectedTraceSink::from_env(run));
        let mut machine = Machine::new(&pool, seed, &trace, Ids::V7, PAGE_3, &[]).await?;
        machine.erases = true;
        machine.run().await?;
        trace.finish().await?;
    }
    Ok(())
}

/// One write transaction may take several revisions, and may stamp a row more than once.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_trace_several_revisions_match_the_model() -> Result<(), TestError> {
    let (_fixture, pool) = fixture().await?;
    for seed in 1..=SEEDS {
        let run = TraceRun::new("pull_revisions", seed)?;
        let trace = SyncTrace::from_sink(SelectedTraceSink::from_env(run));
        let mut machine = Machine::new(&pool, seed, &trace, Ids::V7, PAGE_3, &[]).await?;
        machine.several_revisions = true;
        machine.run().await?;
        trace.finish().await?;
    }
    Ok(())
}

/// Two devices of one owner pull in turns while the writer and purger run.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sync_pull_two_devices_trace_matches_the_model() -> Result<(), TestError> {
    run_devices("pull_two_devices", Ids::V7, PAGE_3, &["phone", "laptop"]).await
}

async fn run_seeds(name: &str, ids: Ids, page: NonZeroUsize) -> Result<(), TestError> {
    run_devices(name, ids, page, &[]).await
}

/// No device names: one device whose lines carry no `client`.
async fn run_devices(
    name: &str,
    ids: Ids,
    page: NonZeroUsize,
    devices: &[&str],
) -> Result<(), TestError> {
    let (_fixture, pool) = fixture().await?;
    for seed in 1..=SEEDS {
        let trace = SyncTrace::from_sink(SelectedTraceSink::from_env(TraceRun::new(name, seed)?));
        Machine::new(&pool, seed, &trace, ids, page, devices)
            .await?
            .run()
            .await?;
        trace.finish().await?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Ids {
    /// `Uuid::from_u128(2k + t)` for the k-th new row of table index `t`.
    Sequential,
    /// `Uuid::now_v7()`.
    V7,
}

struct Machine<'a> {
    pool: &'a PgPool,
    trace: &'a SyncTrace,
    id_kind: Ids,
    page: NonZeroUsize,
    random: Random,
    owner: Uuid,
    ids: Vec<(usize, Uuid)>,
    next_id: u128,
    reference: BTreeMap<Uuid, i64>,
    devices: Vec<Device>,
    next_value: i64,
    /// Some pulls fail after their window opened.
    failures: bool,
    /// Now and then the owner's rows are erased.
    erases: bool,
    /// A write transaction takes up to `MOST_REVISIONS` revisions.
    several_revisions: bool,
}

/// One device's trace, replica and cursor.
struct Device {
    trace: SyncTrace,
    replica: BTreeMap<Uuid, i64>,
    cursor: PullCursor,
    pass_horizon: Option<i64>,
}

impl Device {
    fn new(trace: SyncTrace) -> Self {
        Self {
            trace,
            replica: BTreeMap::new(),
            cursor: PullCursor::START,
            pass_horizon: None,
        }
    }
}

/// How one pull ended.
enum Pulled {
    Served(Served),
    Resync,
    Failed,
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
        trace: &'a SyncTrace,
        id_kind: Ids,
        page: NonZeroUsize,
        names: &[&str],
    ) -> Result<Self, TestError> {
        let devices = if names.is_empty() {
            vec![Device::new(trace.clone())]
        } else {
            names
                .iter()
                .map(|name| Device::new(trace.for_client(name)))
                .collect()
        };
        Ok(Self {
            pool,
            trace,
            id_kind,
            page,
            random: Random(seed),
            owner: create_owner(pool).await?,
            ids: Vec::new(),
            next_id: 0,
            reference: BTreeMap::new(),
            devices,
            next_value: 0,
            failures: false,
            erases: false,
            several_revisions: false,
        })
    }

    async fn run(mut self) -> Result<(), TestError> {
        for _ in 0..STEPS {
            if self.erases && self.wrote() && self.random.below(ERASE_ODDS) == 0 {
                self.erase().await?;
            }
            match self.random.below(10) {
                0..=4 => {
                    let writes = self.transaction();
                    self.write(&writes).await?;
                }
                5 => self.purge().await?,
                _ => {
                    let device = self.random.below(self.devices.len());
                    self.full_pull(device).await?;
                    assert_eq!(
                        self.devices[device].replica, self.reference,
                        "seed {}",
                        self.random.0
                    );
                }
            }
        }
        for device in 0..self.devices.len() {
            self.full_pull(device).await?;
            assert_eq!(self.devices[device].replica, self.reference);
        }
        Ok(())
    }

    /// The trace skips the erase of an owner it has no line of.
    const fn wrote(&self) -> bool {
        self.next_id > 0
    }

    /// The writes of one transaction, a batch per revision.
    fn transaction(&mut self) -> Vec<Vec<Write>> {
        let revisions = if self.several_revisions {
            1 + self.random.below(MOST_REVISIONS)
        } else {
            1
        };
        (0..revisions).map(|_| self.writes()).collect()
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
            let id = match machine.id_kind {
                Ids::Sequential => Uuid::from_u128(2 * machine.next_id + u128::from(table == 1)),
                Ids::V7 => Uuid::now_v7(),
            };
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

    async fn write(&mut self, batches: &[Vec<Write>]) -> Result<(), TestError> {
        let mut transaction = self.pool.begin().await?;
        let mut stamped = Vec::with_capacity(batches.len());
        for writes in batches {
            let revision = baukit_sync::next_revision(&mut transaction, self.owner).await?;
            for write in writes {
                upsert(&mut transaction, self.owner, revision, write).await?;
            }
            let rows: Vec<TracedRow> = writes
                .iter()
                .map(|write| TracedRow {
                    table: write.table,
                    id: write.id,
                    live: !write.deleted,
                })
                .collect();
            stamped.push((revision, rows));
        }
        let revisions: Vec<RevisionWrite<'_>> = stamped
            .iter()
            .map(|(revision, rows)| RevisionWrite {
                revision: *revision,
                rows,
            })
            .collect();
        self.trace
            .commit_writes(transaction, self.owner, &revisions)
            .await?;
        for writes in batches {
            record(&mut self.reference, writes);
        }
        Ok(())
    }

    async fn purge(&self) -> Result<(), TestError> {
        let cutoff = Timestamp::now() - SignedDuration::from_hours(24);
        self.trace
            .purge_tombstones(self.pool, &PURGEABLE, cutoff, PURGE_LIMIT)
            .await?;
        Ok(())
    }

    async fn erase(&mut self) -> Result<(), TestError> {
        let mut transaction = self.pool.begin().await?;
        let revision = baukit_sync::next_revision(&mut transaction, self.owner).await?;
        for table in TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE owner_id = $1"
            )))
            .bind(self.owner)
            .execute(&mut *transaction)
            .await?;
        }
        sqlx::query(
            "INSERT INTO sync_purge_horizons (owner_id, horizon_revision) VALUES ($1, $2)
             ON CONFLICT (owner_id) DO UPDATE SET horizon_revision = EXCLUDED.horizon_revision",
        )
        .bind(self.owner)
        .bind(revision)
        .execute(&mut *transaction)
        .await?;
        self.trace.erased(self.owner, revision).await;
        transaction.commit().await?;
        self.ids.clear();
        self.reference.clear();
        Ok(())
    }

    async fn full_pull(&mut self, device: usize) -> Result<(), TestError> {
        let repeatable = self.random.below(2) == 0;
        loop {
            let concurrent = (self.random.below(3) == 0).then(|| self.transaction());
            let page = self.pull(device, repeatable, concurrent.as_deref()).await?;
            let state = &mut self.devices[device];
            let page = match page {
                Pulled::Served(page) => page,
                Pulled::Resync => {
                    state.replica.clear();
                    state.cursor = PullCursor::START;
                    state.pass_horizon = None;
                    continue;
                }
                Pulled::Failed => continue,
            };
            for row in &page.rows {
                apply_row(&mut state.replica, row);
            }
            state.cursor = page.next;
            state.pass_horizon = page.pass_horizon;
            if !page.more && concurrent.is_none() {
                return Ok(());
            }
        }
    }

    /// One pull transaction; `concurrent` commits from another connection
    /// between the two table reads. With `failures`, one pull in
    /// `FAILURE_ODDS` fails before one of its table queries.
    async fn pull(
        &mut self,
        device: usize,
        repeatable: bool,
        concurrent: Option<&[Vec<Write>]>,
    ) -> Result<Pulled, TestError> {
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
        let state = &self.devices[device];
        let (trace, cursor, pass_horizon) = (state.trace.clone(), state.cursor, state.pass_horizon);
        let window = trace
            .open_pull_window(
                &mut transaction,
                self.owner,
                cursor,
                pass_horizon,
                isolation,
            )
            .await;
        let window = match window {
            Ok(window) => window,
            Err(PullGuardError::Cursor(PullCursorError::ResyncRequired { .. })) => {
                transaction.rollback().await?;
                if let Some(writes) = concurrent {
                    self.write(writes).await?;
                }
                return Ok(Pulled::Resync);
            }
            Err(error) => return Err(error.into()),
        };
        let fail_before = if self.failures {
            Some(self.random.below(FAILURE_ODDS * TABLES.len()))
        } else {
            None
        };
        let mut per_table = Vec::new();
        for (index, table) in TABLES.iter().enumerate() {
            if index == 1
                && let Some(writes) = concurrent
            {
                self.write(writes).await?;
            }
            if fail_before == Some(index) {
                let unwritten = concurrent.filter(|_| index == 0);
                return self.fail_pull(transaction, &trace, unwritten).await;
            }
            let rows = read_table(&mut transaction, self.owner, table, &window, self.page).await?;
            trace
                .table_read(self.owner, index, self.page, &traced_rows(index, &rows))
                .await;
            per_table.push(rows);
        }
        transaction.commit().await?;
        let page = merge_pull_page(&window, per_table, self.page, |row: &Row| {
            PullCursor::after_row(row.revision, row.id)
        });
        let pass_horizon = window.pass_horizon(&page.next);
        trace
            .page_served(self.owner, &window, &page.next, page.more)
            .await;
        Ok(Pulled::Served(Served {
            rows: page.rows,
            next: page.next,
            pass_horizon,
            more: page.more,
        }))
    }

    /// The pull's next statement fails, as on a database that went away: the
    /// pull logs `Abort` and rolls back, then `unwritten` commits.
    async fn fail_pull(
        &mut self,
        mut transaction: Transaction<'_, Postgres>,
        trace: &SyncTrace,
        unwritten: Option<&[Vec<Write>]>,
    ) -> Result<Pulled, TestError> {
        let failed = sqlx::query("SELECT 1 / 0").execute(&mut *transaction).await;
        assert!(failed.is_err(), "division by zero must fail the pull");
        trace.pull_failed(self.owner).await;
        transaction.rollback().await?;
        if let Some(writes) = unwritten {
            self.write(writes).await?;
        }
        Ok(Pulled::Failed)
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

fn traced_rows(table: usize, rows: &[Row]) -> Vec<(TracedRow, i64)> {
    rows.iter()
        .map(|row| {
            let traced = TracedRow {
                table,
                id: row.id,
                live: !row.deleted,
            };
            (traced, row.revision)
        })
        .collect()
}

async fn read_table(
    transaction: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    table: &'static str,
    window: &PullWindow,
    page: NonZeroUsize,
) -> Result<Vec<Row>, TestError> {
    let sql = format!(
        "SELECT revision, id, value, deleted_at IS NOT NULL FROM {table}
         WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
         ORDER BY revision, id LIMIT $5"
    );
    let limit = i64::try_from(page.get())?;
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
