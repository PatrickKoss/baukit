//! Repair of indexes that an interrupted concurrent build left invalid.

use std::{fmt, time::Duration};

use sqlx::{PgConnection, PgPool, QueryBuilder};

const REPAIR_LOCK: i64 = i64::from_be_bytes(*b"baukitix");
const REPAIR_LOCK_POLL: Duration = Duration::from_millis(250);
/// `pg_stat_progress_create_index` hides the table and the index of a build from a role without the
/// rights of the building login, so the table comes from the lock the build holds until it ends:
/// <https://www.postgresql.org/docs/current/monitoring-stats.html#MONITORING-STATS-VIEWS>.
const INVALID_INDEXES: &str = "
    SELECT format('%I.%I', namespace.nspname, class.relname) AS name,
           class.relname ~ '_cc(new|old)[0-9]*$' AS leftover,
           EXISTS (
             SELECT 1
             FROM pg_stat_progress_create_index AS build
             JOIN pg_locks AS held ON held.pid = build.pid
             JOIN pg_database AS database ON database.oid = held.database
             WHERE database.datname = current_database()
               AND held.locktype = 'relation'
               AND held.relation = index.indrelid
               AND held.mode = 'ShareUpdateExclusiveLock'
               AND held.granted
           ) AS building
    FROM pg_index AS index
    JOIN pg_class AS class ON class.oid = index.indexrelid
    JOIN pg_namespace AS namespace ON namespace.oid = class.relnamespace
    WHERE NOT index.indisvalid
      AND class.relkind = 'i'
      AND namespace.nspname = current_schema()
    ORDER BY name";

/// What [`repair_invalid_indexes`] found and did. Names are quoted and include the schema.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct IndexRepair {
    /// Indexes that were invalid and are valid now.
    pub rebuilt: Vec<String>,
    /// Remains of an interrupted `REINDEX CONCURRENTLY` that were dropped.
    pub dropped: Vec<String>,
    /// Invalid indexes on a table where another session is building an index right now.
    pub building: Vec<String>,
}

impl IndexRepair {
    /// Returns `true` when the schema had no invalid index.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rebuilt.is_empty() && self.dropped.is_empty() && self.building.is_empty()
    }
}

impl fmt::Display for IndexRepair {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = [
            ("rebuilt invalid indexes", &self.rebuilt),
            ("dropped leftover indexes", &self.dropped),
            ("another session is building", &self.building),
        ]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(what, names)| format!("{what}: {}", names.join(", ")))
        .collect();
        formatter.write_str(&parts.join("; "))
    }
}

/// Error returned by [`repair_invalid_indexes`].
#[derive(Debug)]
#[non_exhaustive]
pub enum IndexRepairError {
    /// The database could not be asked for its invalid indexes.
    Database(sqlx::Error),
    /// These indexes are still invalid, each with the error of its repair.
    StillInvalid(Vec<(String, sqlx::Error)>),
}

impl fmt::Display for IndexRepairError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => write!(formatter, "invalid indexes not checked: {error}"),
            Self::StillInvalid(failures) => {
                formatter.write_str("indexes that PostgreSQL does not use are still invalid")?;
                for (name, error) in failures {
                    write!(formatter, "; {name}: {error}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for IndexRepairError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::StillInvalid(failures) => failures
                .first()
                .map(|(_, error)| error as &(dyn std::error::Error + 'static)),
        }
    }
}

impl From<sqlx::Error> for IndexRepairError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

struct InvalidIndex {
    /// Quoted by PostgreSQL with `format('%I.%I', ...)`, because a utility statement takes no bound values:
    /// <https://www.postgresql.org/docs/current/functions-string.html#FUNCTIONS-STRING-FORMAT>.
    name: String,
    leftover: bool,
    building: bool,
}

impl InvalidIndex {
    const fn is_abandoned_leftover(&self) -> bool {
        self.leftover && !self.building
    }

    async fn repair(&self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        let command = if self.leftover {
            "DROP INDEX CONCURRENTLY IF EXISTS "
        } else {
            "REINDEX INDEX CONCURRENTLY "
        };
        QueryBuilder::new(command)
            .push(&self.name)
            .build()
            .execute(connection)
            .await
            .map(drop)
    }
}

/// Rebuilds the invalid indexes of the current schema.
///
/// An interrupted `CREATE INDEX CONCURRENTLY IF NOT EXISTS` leaves an index that PostgreSQL does not
/// use. The next migration run skips the build because the name exists, and records success. Call this
/// after `Migrator::run` on the pool of [`crate::connect_for_migrations`], also when the run failed: a
/// later migration may need the index that an earlier run left invalid.
///
/// `REINDEX INDEX CONCURRENTLY` rebuilds each index, and what an interrupted `REINDEX` left is dropped.
/// An index on a table where another session is building one is left alone. Callers that run at the same
/// time take turns through an advisory lock. The timeouts of the pool apply, so a transaction that stays
/// open longer than `lock_timeout` fails the repair, and the next call tries again. Invalid indexes of
/// partitioned tables are not touched, because only attaching the missing partitions makes them valid.
///
/// # Errors
///
/// [`IndexRepairError::StillInvalid`] names each index that is still invalid, such as a unique index over
/// duplicate rows. [`IndexRepairError::Database`] when the check itself fails.
pub async fn repair_invalid_indexes(pool: &PgPool) -> Result<IndexRepair, IndexRepairError> {
    let mut connection = pool.acquire().await?;
    connection.close_on_drop();
    wait_for_repair_lock(&mut connection).await?;

    let mut repair = IndexRepair::default();
    let mut failures = Vec::new();
    for index in invalid_indexes(&mut connection).await? {
        if index.building {
            repair.building.push(index.name);
            continue;
        }
        match index.repair(&mut connection).await {
            Ok(()) if index.leftover => repair.dropped.push(index.name),
            Ok(()) => repair.rebuilt.push(index.name),
            Err(error) => failures.push((index.name, error)),
        }
    }
    if failures.is_empty() {
        return Ok(repair);
    }

    drop_new_leftovers(&mut connection, &mut failures).await?;
    let remaining = invalid_indexes(&mut connection).await?;
    failures.retain(|(name, _)| remaining.iter().any(|index| index.name == *name));
    if failures.is_empty() {
        Ok(repair)
    } else {
        Err(IndexRepairError::StillInvalid(failures))
    }
}

/// Polls, because a session that waits inside `pg_advisory_lock` holds a snapshot, and the concurrent
/// build of the lock's holder waits for that snapshot:
/// <https://www.postgresql.org/docs/current/sql-createindex.html#SQL-CREATEINDEX-CONCURRENTLY>.
async fn wait_for_repair_lock(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    while !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)")
        .bind(REPAIR_LOCK)
        .fetch_one(&mut *connection)
        .await?
    {
        tokio::time::sleep(REPAIR_LOCK_POLL).await;
    }
    Ok(())
}

async fn invalid_indexes(connection: &mut PgConnection) -> Result<Vec<InvalidIndex>, sqlx::Error> {
    let rows: Vec<(String, bool, bool)> = sqlx::query_as(INVALID_INDEXES)
        .fetch_all(connection)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(name, leftover, building)| InvalidIndex {
            name,
            leftover,
            building,
        })
        .collect())
}

async fn drop_new_leftovers(
    connection: &mut PgConnection,
    failures: &mut Vec<(String, sqlx::Error)>,
) -> Result<(), sqlx::Error> {
    let leftovers = invalid_indexes(connection).await?;
    for index in leftovers
        .into_iter()
        .filter(InvalidIndex::is_abandoned_leftover)
    {
        if failures.iter().any(|(name, _)| *name == index.name) {
            continue;
        }
        if let Err(error) = index.repair(connection).await {
            failures.push((index.name, error));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "postgres_indexes/tests.rs"]
mod tests;
