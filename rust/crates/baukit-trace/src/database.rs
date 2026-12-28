//! The cross-process trace order in PostgreSQL.
//!
//! Every event that one process's database change decides takes its `seq` from
//! `nextval('baukit_trace_seq')` and is inserted into `baukit_trace_events` on
//! the connection that made the change, before its transaction commits. The
//! line then exists exactly when the change does, and lines from every process
//! sort into the order PostgreSQL serialized them. The sequence comes from the
//! baukit-jobs migration `0010_baukit_jobs_trace_seq.sql`. The table has no
//! migration: [`create_events_table`] creates it in the step that runs the
//! migrations, and [`DatabaseTrace::prepare`] on first use where it is missing.

use std::sync::atomic::{AtomicBool, Ordering};

use sqlx::{Acquire, PgConnection, PgPool, Postgres, Transaction};

use crate::{SelectedTraceSink, TraceError, TraceRecord};

const NEXT_SEQ_SQL: &str = "SELECT nextval('baukit_trace_seq')";
const TABLE_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('baukit-trace:events', 0))";
const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS baukit_trace_events (seq BIGINT PRIMARY KEY, process TEXT NOT NULL, line TEXT NOT NULL)";
const INSERT_SQL: &str = "INSERT INTO baukit_trace_events (seq, process, line) VALUES ($1, $2, $3)";
const TABLE_EXISTS_SQL: &str = "SELECT to_regclass('baukit_trace_events') IS NOT NULL";
const EXPORT_SQL: &str = "SELECT line FROM baukit_trace_events ORDER BY seq";

/// Converts a sequence value from PostgreSQL.
///
/// # Errors
/// [`TraceError::OutOfRange`] for a negative value.
pub fn seq_value(value: i64) -> Result<u64, TraceError> {
    u64::try_from(value).map_err(|_| TraceError::OutOfRange {
        field: "seq",
        value: value.unsigned_abs(),
    })
}

/// Takes the next `baukit_trace_seq` value on `conn`. Inside a transaction
/// that holds a lock, the value is above that of every event the lock waited
/// for.
///
/// # Errors
/// [`TraceError::Database`] when the query fails.
pub async fn next_seq(conn: &mut PgConnection) -> Result<u64, TraceError> {
    let value: i64 = sqlx::query_scalar(NEXT_SEQ_SQL).fetch_one(conn).await?;
    seq_value(value)
}

/// Creates `baukit_trace_events` when it is missing. Concurrent callers
/// serialize on an advisory lock.
///
/// A trace build calls it with the login that runs the migrations when the
/// login of its processes may not create tables. It takes a pool or a connection.
///
/// # Errors
/// [`TraceError::Database`] when a statement fails.
pub async fn create_events_table<'c>(
    database: impl Acquire<'c, Database = Postgres> + Send,
) -> Result<(), TraceError> {
    let mut transaction = database.begin().await?;
    for sql in [TABLE_LOCK_SQL, CREATE_TABLE_SQL] {
        sqlx::query(sql).execute(&mut *transaction).await?;
    }
    transaction.commit().await?;
    Ok(())
}

async fn events_table_exists(pool: &PgPool) -> Result<bool, TraceError> {
    Ok(sqlx::query_scalar(TABLE_EXISTS_SQL).fetch_one(pool).await?)
}

/// Every line in `baukit_trace_events`, ordered by `seq`; empty when no traced
/// process created the table. Write them next to the trace files before
/// `baukit models trace --collect` merges the directory.
///
/// # Errors
/// [`TraceError::Database`] when a query fails.
pub async fn database_trace_lines(pool: &PgPool) -> Result<Vec<String>, TraceError> {
    if !events_table_exists(pool).await? {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_scalar(EXPORT_SQL).fetch_all(pool).await?)
}

/// One process's sink plus the table its database events go to.
#[derive(Debug)]
pub struct DatabaseTrace {
    sink: SelectedTraceSink,
    table_ready: AtomicBool,
}

impl DatabaseTrace {
    #[must_use]
    pub const fn new(sink: SelectedTraceSink) -> Self {
        Self {
            sink,
            table_ready: AtomicBool::new(false),
        }
    }

    /// The process's own sink, for events no database change decides.
    #[must_use]
    pub const fn sink(&self) -> &SelectedTraceSink {
        &self.sink
    }

    /// Makes sure once per process that `baukit_trace_events` exists when the
    /// sink writes lines. A login without `CREATE` on the schema needs
    /// [`create_events_table`] to have run before.
    ///
    /// # Errors
    /// [`TraceError::Database`] when a statement fails.
    pub async fn prepare(&self, pool: &PgPool) -> Result<(), TraceError> {
        if self.sink.process().is_none() || self.table_ready.load(Ordering::Acquire) {
            return Ok(());
        }
        if !events_table_exists(pool).await? {
            create_events_table(pool).await?;
        }
        self.table_ready.store(true, Ordering::Release);
        Ok(())
    }

    /// Inserts `record` with `seq` on `conn`, in the transaction of the change
    /// it describes. Writes nothing when the sink is the no-op sink.
    ///
    /// # Errors
    /// [`TraceError::Database`] when the insert fails, and the encoding errors
    /// of [`crate::encode_line`].
    pub async fn record(
        &self,
        conn: &mut PgConnection,
        record: &TraceRecord,
        seq: u64,
    ) -> Result<(), TraceError> {
        let (Some(line), Some(process)) =
            (self.sink.encode_with_seq(record, seq)?, self.sink.process())
        else {
            return Ok(());
        };
        let seq = i64::try_from(seq).map_err(|_| TraceError::OutOfRange {
            field: "seq",
            value: seq,
        })?;
        sqlx::query(INSERT_SQL)
            .bind(seq)
            .bind(process)
            .bind(line)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Takes the next sequence value on `conn` and inserts `record` with it.
    ///
    /// # Errors
    /// The errors of [`next_seq`] and [`Self::record`].
    pub async fn record_next(
        &self,
        conn: &mut PgConnection,
        record: &TraceRecord,
    ) -> Result<(), TraceError> {
        if self.sink.process().is_none() {
            return Ok(());
        }
        let seq = next_seq(conn).await?;
        self.record(conn, record, seq).await
    }
}

/// The transaction a single-statement write runs in, so its trace line
/// commits with it.
#[derive(Debug)]
pub struct TraceTx(Transaction<'static, Postgres>);

impl TraceTx {
    /// # Errors
    /// [`TraceError::Database`] when no connection is available.
    pub async fn begin(pool: &PgPool) -> Result<Self, TraceError> {
        Ok(Self(pool.begin().await?))
    }

    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.0
    }

    /// # Errors
    /// [`TraceError::Database`] when the commit fails.
    pub async fn commit(self) -> Result<(), TraceError> {
        Ok(self.0.commit().await?)
    }
}
