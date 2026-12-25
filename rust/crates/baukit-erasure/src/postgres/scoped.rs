//! The fenced writes of one request, and what a new one does while one of them is open.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use baukit_core::clock::Clock;
use jiff::Timestamp;
use jiff_sqlx::Timestamp as SqlxTimestamp;
use sqlx::{PgConnection, Postgres, Transaction};

use super::PostgresErasureStore;
use crate::{
    ErasureError,
    hash::{SUBJECT_DOMAIN, lock_id},
    write_fence::record_in_scope,
};

const TRY_LOCK_SQL: &str = "SELECT pg_try_advisory_xact_lock($1), pg_backend_pid(), now()";
const LOCK_SQL: &str = "SELECT pg_backend_pid(), now() FROM pg_advisory_xact_lock($1)";
/// A transaction is one backend at one start time, because a pool reuses its connections. The
/// start time is NULL for a session of a role that this one may not see.
const HELD_BY_SQL: &str = "SELECT EXISTS (
    SELECT 1 FROM pg_locks AS held
    JOIN pg_stat_activity AS session ON session.pid = held.pid
    JOIN unnest($2::int4[], $3::timestamptz[]) AS own (pid, started)
      ON own.pid = held.pid AND own.started = coalesce(session.xact_start, own.started)
    WHERE held.locktype = 'advisory' AND held.granted AND held.objsubid = 1
      AND held.database = (SELECT oid FROM pg_database WHERE datname = current_database())
      AND held.classid::bigint = ($1 >> 32) & 4294967295
      AND held.objid::bigint = $1 & 4294967295
)";

/// The transactions that took the subject lock for one request, by backend.
#[derive(Clone, Default)]
pub(crate) struct ScopedWrites(Arc<Mutex<HashMap<i32, SqlxTimestamp>>>);

impl ScopedWrites {
    pub(crate) fn record(&self, backend: i32, started: SqlxTimestamp) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(backend, started);
    }

    fn transactions(&self) -> (Vec<i32>, Vec<SqlxTimestamp>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(backend, started)| (*backend, *started))
            .unzip()
    }

    /// Whether another transaction of the same request holds the lock `id`.
    async fn hold(&self, connection: &mut PgConnection, id: i64) -> Result<bool, sqlx::Error> {
        let (backends, starts) = self.transactions();
        if backends.is_empty() {
            return Ok(false);
        }
        sqlx::query_scalar(HELD_BY_SQL)
            .bind(id)
            .bind(backends)
            .bind(starts)
            .fetch_one(connection)
            .await
    }
}

impl<C: Clock> PostgresErasureStore<C> {
    /// Takes the subject lock and records its transaction in the scope of the request, if any.
    pub(super) async fn lock_for_request(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<(), ErasureError> {
        let (backend, started): (i32, SqlxTimestamp) = sqlx::query_as(LOCK_SQL)
            .bind(lock_id(SUBJECT_DOMAIN, subject))
            .fetch_one(connection)
            .await?;
        record_in_scope(backend, started);
        Ok(())
    }

    /// Locks `subject` on `connection` and answers whether this session passes the fence.
    #[cfg(feature = "activity")]
    pub(crate) async fn lock_and_admit(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<bool, ErasureError> {
        self.lock_for_request(connection, subject).await?;
        Ok(!self.fenced(connection, subject, authenticated_at).await?)
    }

    #[cfg(feature = "activity")]
    pub(crate) async fn begin_unguarded(
        &self,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        self.pool.begin().await
    }

    /// [`Self::begin_guarded_write`] that answers `None` while another transaction holds the
    /// subject lock.
    pub(crate) async fn try_begin_guarded_write(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<Option<Transaction<'static, Postgres>>, ErasureError> {
        self.trace.tracer().prepare(&self.pool).await?;
        let mut transaction = self.pool.begin().await?;
        if !self.take_free_lock(&mut transaction, subject).await? {
            return Ok(None);
        }
        self.admit(&mut transaction, subject, authenticated_at)
            .await?;
        Ok(Some(transaction))
    }

    /// [`Self::begin_guarded_write`] that warns before it waits for a transaction in `writes`. It
    /// waits all the same, because a future that runs beside this one can end that transaction.
    pub(crate) async fn begin_with_warning(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
        writes: &ScopedWrites,
    ) -> Result<Transaction<'static, Postgres>, ErasureError> {
        self.trace.tracer().prepare(&self.pool).await?;
        let mut transaction = self.pool.begin().await?;
        if !self.take_free_lock(&mut transaction, subject).await? {
            if writes
                .hold(&mut transaction, lock_id(SUBJECT_DOMAIN, subject))
                .await?
            {
                tracing::warn!(
                    "a fenced write waits for another open fenced write of the same request; end \
                     that one first or pass its connection, otherwise the request waits for \
                     itself until lock_timeout"
                );
            }
            self.lock_for_request(&mut transaction, subject).await?;
        }
        self.admit(&mut transaction, subject, authenticated_at)
            .await?;
        Ok(transaction)
    }

    async fn take_free_lock(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<bool, ErasureError> {
        let (locked, backend, started): (bool, i32, SqlxTimestamp) = sqlx::query_as(TRY_LOCK_SQL)
            .bind(lock_id(SUBJECT_DOMAIN, subject))
            .fetch_one(connection)
            .await?;
        if locked {
            record_in_scope(backend, started);
        }
        Ok(locked)
    }
}
