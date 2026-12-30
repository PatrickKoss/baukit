//! Holds `MemorySyncStore` equal to the PostgreSQL reference schema on generated command
//! streams, and runs the pull-conformance helper against the memory store.
use std::{
    collections::HashMap,
    error::Error,
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
};

use baukit_sync::{
    memory::{MemorySyncError, MemorySyncRow, MemorySyncStore, MemorySyncWrite},
    pull::{PullCursor, merge_pull_page, open_pull_window},
    purge::PullGuardError,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, PULL_CONFORMANCE_TABLES,
    PullConformanceAdapter, PullConformanceCursor, PullConformanceOptions, PullConformancePage,
    PulledRow, assert_differential, assert_pull_conformance, assert_pull_conformance_with,
};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const TABLES: [&str; 2] = ["notes", "tags"];
const OWNERS: usize = 2;
const ROW_IDS: u64 = 5;
const MAX_LIMIT: u64 = 4;

#[derive(Clone, Debug)]
enum Command {
    Write {
        owner: usize,
        table: usize,
        rows: Vec<(u128, i64, bool)>,
    },
    EraseRows(usize),
    EraseOwner(usize),
    Pull {
        owner: usize,
        restart: bool,
        limit: usize,
    },
    PullNegative(usize),
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let owner = rng.index(OWNERS);
    match rng.below(12) {
        0..=4 => Command::Write {
            owner,
            table: rng.index(TABLES.len()),
            rows: (0..=rng.below(2))
                .map(|_| {
                    (
                        u128::from(rng.below(ROW_IDS)) + 1,
                        i64::try_from(rng.below(100)).unwrap_or(0),
                        rng.chance(1, 4),
                    )
                })
                .collect(),
        },
        5 => Command::EraseRows(owner),
        6 => Command::EraseOwner(owner),
        7 => Command::PullNegative(owner),
        _ => Command::Pull {
            owner,
            restart: rng.chance(1, 4),
            limit: usize::try_from(rng.below(MAX_LIMIT)).unwrap_or(0) + 1,
        },
    }
}

#[derive(Debug, PartialEq)]
enum Observed {
    Written,
    Page {
        rows: Vec<MemorySyncRow>,
        next: PullCursor,
        more: bool,
        pass_horizon: Option<i64>,
    },
    Refused(String),
    Failed(String),
}

fn guard_error(error: PullGuardError) -> Observed {
    match error {
        PullGuardError::Cursor(cursor) => Observed::Refused(format!("{cursor:?}")),
        other => Observed::Failed(other.to_string()),
    }
}

/// The store operations the streams call, run against memory or PostgreSQL.
trait SyncStore {
    async fn write(&self, owner: Uuid, table: usize, writes: &[MemorySyncWrite]) -> Observed;
    async fn erase_rows(&self, owner: Uuid) -> Observed;
    async fn erase_owner(&self, owner: Uuid) -> Observed;
    async fn pull(
        &self,
        owner: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        limit: NonZeroUsize,
    ) -> Observed;
}

fn memory_observed(result: Result<(), MemorySyncError>) -> Observed {
    match result {
        Ok(()) => Observed::Written,
        Err(MemorySyncError::Pull(error)) => guard_error(error),
        Err(other) => Observed::Failed(other.to_string()),
    }
}

impl SyncStore for MemorySyncStore {
    async fn write(&self, owner: Uuid, table: usize, writes: &[MemorySyncWrite]) -> Observed {
        memory_observed(MemorySyncStore::write(self, owner, table, writes).map(|_| ()))
    }

    async fn erase_rows(&self, owner: Uuid) -> Observed {
        memory_observed(self.erase_rows_keeping_counter(owner))
    }

    async fn erase_owner(&self, owner: Uuid) -> Observed {
        MemorySyncStore::erase_owner(self, owner);
        Observed::Written
    }

    async fn pull(
        &self,
        owner: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        limit: NonZeroUsize,
    ) -> Observed {
        match MemorySyncStore::pull(self, owner, after, pass_horizon, limit) {
            Ok(pulled) => Observed::Page {
                rows: pulled.page.rows,
                next: pulled.page.next,
                more: pulled.page.more,
                pass_horizon: pulled.pass_horizon,
            },
            Err(error) => memory_observed(Err(error)),
        }
    }
}

struct PostgresStore {
    pool: PgPool,
}

fn table_name(table: usize) -> Result<&'static str, TestError> {
    TABLES
        .get(table)
        .copied()
        .ok_or_else(|| "table index".into())
}

impl PostgresStore {
    async fn try_write(
        &self,
        owner: Uuid,
        table: usize,
        writes: &[MemorySyncWrite],
    ) -> Result<(), TestError> {
        let table = table_name(table)?;
        let mut transaction = self.pool.begin().await?;
        let revision = baukit_sync::next_revision(&mut transaction, owner).await?;
        for write in writes {
            let sql = format!(
                "INSERT INTO {table} (owner_id, id, value, deleted, revision) VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (owner_id, id) DO UPDATE
                 SET value = EXCLUDED.value, deleted = EXCLUDED.deleted, revision = EXCLUDED.revision"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(owner)
                .bind(write.id)
                .bind(write.value)
                .bind(write.deleted)
                .bind(revision)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn try_erase_rows(&self, owner: Uuid) -> Result<(), TestError> {
        let mut transaction = self.pool.begin().await?;
        for table in TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE owner_id = $1"
            )))
            .bind(owner)
            .execute(&mut *transaction)
            .await?;
        }
        let horizon = baukit_sync::next_revision(&mut transaction, owner).await?;
        sqlx::query(
            "INSERT INTO sync_purge_horizons (owner_id, horizon_revision) VALUES ($1, $2)
             ON CONFLICT (owner_id) DO UPDATE SET horizon_revision = EXCLUDED.horizon_revision",
        )
        .bind(owner)
        .bind(horizon)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn try_erase_owner(&self, owner: Uuid) -> Result<(), TestError> {
        sqlx::query("DELETE FROM sync_revisions WHERE owner_id = $1")
            .bind(owner)
            .execute(&self.pool)
            .await?;
        self.ensure_owner(owner).await
    }

    async fn ensure_owner(&self, owner: Uuid) -> Result<(), TestError> {
        let mut transaction = self.pool.begin().await?;
        baukit_sync::ensure_owner(&mut transaction, owner).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn try_pull(
        &self,
        owner: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        limit: NonZeroUsize,
    ) -> Result<Observed, TestError> {
        let mut transaction = self.pool.begin().await?;
        let window = match open_pull_window(&mut transaction, owner, after, pass_horizon).await {
            Ok(window) => window,
            Err(error) => return Ok(guard_error(error)),
        };
        let mut per_table = Vec::new();
        for table in TABLES {
            per_table.push(read_table(&mut transaction, owner, table, &window, limit).await?);
        }
        transaction.commit().await?;
        let page = merge_pull_page(&window, per_table, limit, |row: &MemorySyncRow| {
            PullCursor::after_row(row.revision, row.id)
        });
        Ok(Observed::Page {
            pass_horizon: window.pass_horizon(&page.next),
            rows: page.rows,
            next: page.next,
            more: page.more,
        })
    }
}

async fn read_table(
    transaction: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    table: &'static str,
    window: &baukit_sync::pull::PullWindow,
    limit: NonZeroUsize,
) -> Result<Vec<MemorySyncRow>, TestError> {
    let sql = format!(
        "SELECT revision, id, value, deleted FROM {table}
         WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
         ORDER BY revision, id LIMIT $5"
    );
    let rows: Vec<(i64, Uuid, i64, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(owner)
        .bind(window.hi)
        .bind(window.after.revision)
        .bind(window.after.id)
        .bind(i64::try_from(limit.get())?)
        .fetch_all(&mut **transaction)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(revision, id, value, deleted)| MemorySyncRow {
            revision,
            id,
            value,
            deleted,
        })
        .collect())
}

fn failed(result: Result<(), TestError>) -> Observed {
    match result {
        Ok(()) => Observed::Written,
        Err(error) => match error.downcast::<sqlx::Error>() {
            Ok(error) if matches!(*error, sqlx::Error::RowNotFound) => {
                Observed::Failed(MemorySyncError::UnknownOwner.to_string())
            }
            Ok(error) => Observed::Failed(error.to_string()),
            Err(error) => Observed::Failed(error.to_string()),
        },
    }
}

impl SyncStore for PostgresStore {
    async fn write(&self, owner: Uuid, table: usize, writes: &[MemorySyncWrite]) -> Observed {
        failed(self.try_write(owner, table, writes).await)
    }

    async fn erase_rows(&self, owner: Uuid) -> Observed {
        failed(self.try_erase_rows(owner).await)
    }

    async fn erase_owner(&self, owner: Uuid) -> Observed {
        failed(self.try_erase_owner(owner).await)
    }

    async fn pull(
        &self,
        owner: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        limit: NonZeroUsize,
    ) -> Observed {
        self.try_pull(owner, after, pass_horizon, limit)
            .await
            .unwrap_or_else(|error| Observed::Failed(error.to_string()))
    }
}

/// A client per owner that keeps the cursor and pass horizon of its last page.
struct Driver<S> {
    store: S,
    owners: [Uuid; OWNERS],
    clients: HashMap<usize, (PullCursor, Option<i64>)>,
}

impl<S: SyncStore> Driver<S> {
    fn owner(&self, index: usize) -> Uuid {
        self.owners.get(index).copied().unwrap_or(Uuid::nil())
    }
}

impl<S: SyncStore> DifferentialSubject<Command> for Driver<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        match command {
            Command::Write { owner, table, rows } => {
                let writes: Vec<MemorySyncWrite> = rows
                    .iter()
                    .map(|&(id, value, deleted)| MemorySyncWrite {
                        id: Uuid::from_u128(id),
                        value,
                        deleted,
                    })
                    .collect();
                self.store.write(self.owner(*owner), *table, &writes).await
            }
            Command::EraseRows(owner) => self.store.erase_rows(self.owner(*owner)).await,
            Command::EraseOwner(owner) => self.store.erase_owner(self.owner(*owner)).await,
            Command::PullNegative(owner) => {
                self.store
                    .pull(
                        self.owner(*owner),
                        PullCursor::after_revision(-1),
                        None,
                        NonZeroUsize::MIN,
                    )
                    .await
            }
            Command::Pull {
                owner,
                restart,
                limit,
            } => {
                let start = (PullCursor::START, None);
                let (after, pass_horizon) = if *restart {
                    start
                } else {
                    self.clients.get(owner).copied().unwrap_or(start)
                };
                let limit = NonZeroUsize::new(*limit).unwrap_or(NonZeroUsize::MIN);
                let observed = self
                    .store
                    .pull(self.owner(*owner), after, pass_horizon, limit)
                    .await;
                let client = match &observed {
                    Observed::Page {
                        next, pass_horizon, ..
                    } => (*next, *pass_horizon),
                    _ => start,
                };
                self.clients.insert(*owner, client);
                observed
            }
        }
    }
}

fn driver<S>(store: S) -> Driver<S> {
    Driver {
        store,
        owners: [Uuid::new_v4(), Uuid::new_v4()],
        clients: HashMap::new(),
    }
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
                 deleted BOOLEAN NOT NULL,
                 revision BIGINT NOT NULL,
                 PRIMARY KEY (owner_id, id)
             );"
        )))
        .execute(&pool)
        .await?;
    }
    Ok((fixture, pool))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_store_matches_postgres_on_generated_streams() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || {
            let subject = driver(PostgresStore { pool: pool.clone() });
            for owner in subject.owners {
                subject.store.ensure_owner(owner).await?;
            }
            Ok::<_, TestError>(subject)
        },
        async || {
            let subject = driver(MemorySyncStore::new(TABLES.len()));
            for owner in subject.owners {
                subject.store.ensure_owner(owner);
            }
            Ok::<_, TestError>(subject)
        },
    )
    .await;
    Ok(())
}

struct MemoryConformance(MemorySyncStore);

impl PullConformanceAdapter for MemoryConformance {
    type Error = MemorySyncError;

    async fn create_owner(&self) -> Result<Uuid, MemorySyncError> {
        let owner = Uuid::new_v4();
        self.0.ensure_owner(owner);
        Ok(owner)
    }

    async fn write(
        &self,
        owner: Uuid,
        table: usize,
        rows: &[(Uuid, i64)],
    ) -> Result<(), MemorySyncError> {
        let writes: Vec<MemorySyncWrite> = rows
            .iter()
            .map(|&(id, value)| MemorySyncWrite {
                id,
                value,
                deleted: false,
            })
            .collect();
        self.0.write(owner, table, &writes).map(|_| ())
    }

    async fn pull(
        &self,
        owner: Uuid,
        after: PullConformanceCursor,
        limit: u32,
    ) -> Result<PullConformancePage, MemorySyncError> {
        let limit = usize::try_from(limit)
            .ok()
            .and_then(NonZeroUsize::new)
            .unwrap_or(NonZeroUsize::MIN);
        let pulled = self
            .0
            .pull(owner, PullCursor::after_row(after.0, after.1), None, limit)?;
        Ok(PullConformancePage {
            rows: pulled
                .page
                .rows
                .iter()
                .map(|row| PulledRow {
                    revision: row.revision,
                    id: row.id,
                    value: row.value,
                })
                .collect(),
            next: (pulled.page.next.revision, pulled.page.next.id),
            more: pulled.page.more,
        })
    }
}

#[tokio::test]
async fn memory_store_passes_the_pull_conformance_helper() {
    assert_pull_conformance(&MemoryConformance(MemorySyncStore::new(
        PULL_CONFORMANCE_TABLES,
    )))
    .await;
}

#[tokio::test]
async fn memory_store_with_three_tables_passes_the_pull_conformance_helper() {
    let tables = NonZeroUsize::MIN.saturating_add(2);
    let options = PullConformanceOptions::default()
        .with_tables(tables)
        .with_limit(NonZeroU32::MIN.saturating_add(3));
    let store = MemoryConformance(MemorySyncStore::new(tables.get()));
    assert_pull_conformance_with(&store, options).await;
}
