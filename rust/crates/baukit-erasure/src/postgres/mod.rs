//! The PostgreSQL erasure store. Products apply the reference migrations.

mod operator;
mod port;

use baukit_config::Secret;
use baukit_core::clock::{Clock, SystemClock};
use baukit_trace::always;
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub use port::PgUnitOfWork;

use crate::hash::{KeyRing, SUBJECT_DOMAIN};
use crate::trace::{ErasureTrace, Event};
use crate::{ErasureError, ErasureOutcome, ErasureState};

/// Mirrored by [`crate::kernel::fence_rejects`]; keep both in step. `$1` is every hash of
/// the subject, one per configured key.
pub const REJECTED_SESSION_SQL: &str = "SELECT EXISTS (
    SELECT 1 FROM erasure_fences AS fence
    WHERE fence.subject_hash = ANY($1) AND (
        $2::timestamptz IS NULL OR $2 <= fence.erased_at OR EXISTS (
            SELECT 1 FROM erasure_operations AS operation
            WHERE operation.subject_hash = ANY($1) AND operation.state <> 'completed'
        )
    )
)";
/// PostgreSQL receipt and fence store. Products apply the reference migration.
#[derive(Clone)]
pub struct PostgresErasureStore<C = SystemClock> {
    pool: PgPool,
    clock: C,
    keys: KeyRing,
    trace: ErasureTrace,
}
impl PostgresErasureStore {
    /// Requires at least 32 bytes of secret key material.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Configuration`] when `hash_key` is shorter than 32 bytes.
    pub fn new(pool: PgPool, hash_key: Secret<String>) -> Result<Self, ErasureError> {
        Self::with_retired_keys(pool, hash_key, Vec::new())
    }
    /// Rotates to `hash_key` while rows hashed with `retired` keys still match.
    ///
    /// New rows use `hash_key`. Every locked access to a subject rewrites its rows to
    /// `hash_key`, and [`Self::rehash_subjects`] does the same for a list of subjects. Drop a
    /// retired key only after every erased subject was rehashed, or its fence stops matching.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Configuration`] when any key is shorter than 32 bytes.
    pub fn with_retired_keys(
        pool: PgPool,
        hash_key: Secret<String>,
        retired: Vec<Secret<String>>,
    ) -> Result<Self, ErasureError> {
        let keys = KeyRing::new(hash_key, retired)?;
        crate::metrics::describe();
        Ok(Self {
            pool,
            clock: SystemClock,
            keys,
            trace: ErasureTrace::disabled(),
        })
    }
}
impl<C: Clock> PostgresErasureStore<C> {
    /// Reads completion times, fence times and job schedules from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> PostgresErasureStore<D> {
        PostgresErasureStore {
            pool: self.pool,
            clock,
            keys: self.keys,
            trace: self.trace,
        }
    }
    pub(crate) const fn clock(&self) -> &C {
        &self.clock
    }
    /// Stores the pending `outcome` and fences the subject at the clock's now.
    async fn insert_operation(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        key_hash: &[u8],
        outcome: &ErasureOutcome,
    ) -> Result<(), ErasureError> {
        let subject_hash = self.subject_hash(subject);
        sqlx::query("INSERT INTO erasure_operations (id, subject_hash, key_hash, state, response) VALUES ($1, $2, $3, 'pending', $4)")
            .bind(outcome.operation_id).bind(&subject_hash).bind(key_hash)
            .bind(serde_json::to_value(outcome)?)
            .execute(&mut *connection).await?;
        sqlx::query("INSERT INTO erasure_fences (subject_hash, erased_at) VALUES ($1, $2) ON CONFLICT (subject_hash) DO UPDATE SET erased_at = $2")
            .bind(&subject_hash)
            .bind(self.clock.now().to_sqlx())
            .execute(connection)
            .await?;
        Ok(())
    }
    /// Emits ErasureSaga trace events for every erase, identity deletion and guarded write
    /// that goes through this store. Without the `trace-validation` feature it changes nothing.
    #[must_use]
    pub fn with_trace(mut self, trace: ErasureTrace) -> Self {
        self.trace = trace;
        self
    }
    #[cfg(feature = "trace-validation")]
    pub(crate) const fn trace(&self) -> &ErasureTrace {
        &self.trace
    }
    /// Underlying product pool for worker composition.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
    /// Keyed subject hash under the current key, never the provider subject itself.
    pub fn subject_hash(&self, subject: &str) -> Vec<u8> {
        self.keys.hash(SUBJECT_DOMAIN, subject)
    }
    fn subject_hashes(&self, subject: &str) -> Vec<Vec<u8>> {
        self.keys.hashes(SUBJECT_DOMAIN, subject)
    }
    /// Locks `subject` and moves its fence and operations from retired keys to the current
    /// key. Call it while still holding retired keys, then drop them.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Database`] when a lock, query or commit fails.
    pub async fn rehash_subjects(&self, subjects: &[&str]) -> Result<u64, ErasureError> {
        let mut moved = 0;
        for subject in subjects {
            let mut transaction = self.pool.begin().await?;
            moved += self.lock_subject(&mut transaction, subject).await?;
            transaction.commit().await?;
        }
        Ok(moved)
    }
    /// Locks every hash of `subject` and rewrites retired-key rows to the current key.
    async fn lock_subject(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<u64, ErasureError> {
        lock_all(connection, &self.subject_hashes(subject)).await?;
        let current = self.subject_hash(subject);
        let hashes = self.keys.retired_hashes(SUBJECT_DOMAIN, subject);
        if hashes.is_empty() {
            return Ok(0);
        }
        let fences = sqlx::query(
            "WITH retired AS (DELETE FROM erasure_fences WHERE subject_hash = ANY($2) RETURNING erased_at)
             INSERT INTO erasure_fences (subject_hash, erased_at)
             SELECT $1, max(erased_at) FROM retired HAVING count(*) > 0
             ON CONFLICT (subject_hash)
             DO UPDATE SET erased_at = GREATEST(erasure_fences.erased_at, EXCLUDED.erased_at)",
        )
        .bind(&current)
        .bind(&hashes)
        .execute(&mut *connection)
        .await?
        .rows_affected();
        let operations = sqlx::query(
            "UPDATE erasure_operations SET subject_hash = $1 WHERE subject_hash = ANY($2)",
        )
        .bind(&current)
        .bind(&hashes)
        .execute(&mut *connection)
        .await?
        .rows_affected();
        Ok(fences + operations)
    }
    /// Locks subject resolution against erasure and checks this session in the same transaction.
    /// Admission requires a login after the fence and no unfinished erasure operations.
    ///
    /// # Errors
    ///
    /// [`ErasureError::ProfileErased`] when the session is fenced, and
    /// [`ErasureError::Database`] when locking or the fence query fails.
    pub async fn guard_subject(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        let tracer = self.trace.tracer();
        tracer.prepare(&self.pool).await?;
        match self.guard(transaction, subject, authenticated_at).await {
            Ok(()) => {
                tracer
                    .emit(transaction, subject, Event::request_guarded())
                    .await
            }
            Err(ErasureError::ProfileErased) => {
                tracer
                    .emit_on(&self.pool, subject, Event::request_rejected())
                    .await?;
                Err(ErasureError::ProfileErased)
            }
            Err(error) => Err(error),
        }
    }
    async fn guard(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        self.lock_subject(connection, subject).await?;
        let fenced: bool = sqlx::query_scalar(REJECTED_SESSION_SQL)
            .bind(self.subject_hashes(subject))
            .bind(authenticated_at.map(ToSqlx::to_sqlx))
            .fetch_one(&mut *connection)
            .await?;
        if fenced {
            Err(ErasureError::ProfileErased)
        } else {
            Ok(())
        }
    }
    /// Begins a product write transaction that already holds the subject lock and passed the
    /// fence. Run every product write for an authenticated subject through it: an erase
    /// that commits first rejects the write, and an erase that starts later waits for the
    /// write to commit and then deletes its rows.
    ///
    /// # Errors
    ///
    /// [`ErasureError::ProfileErased`] when the session is fenced, and
    /// [`ErasureError::Database`] when the transaction, lock or fence query fails.
    pub async fn begin_guarded_write(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<Transaction<'static, Postgres>, ErasureError> {
        let mut transaction = self.pool.begin().await?;
        self.guard_subject(&mut transaction, subject, authenticated_at)
            .await?;
        Ok(transaction)
    }
    /// Returns whether this session is rejected, without creating a profile.
    /// This read takes no lock, so it cannot protect a later write. Use
    /// [`Self::begin_guarded_write`] or [`Self::guard_subject`] for writes.
    /// A missing login time keeps a subject fenced permanently.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Database`] when the fence query fails.
    pub async fn is_fenced(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<bool, ErasureError> {
        Ok(sqlx::query_scalar(REJECTED_SESSION_SQL)
            .bind(self.subject_hashes(subject))
            .bind(authenticated_at.map(ToSqlx::to_sqlx))
            .fetch_one(&self.pool)
            .await?)
    }
    /// Subject-authorized status lookup. Unknown and foreign operations both return None.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Database`] when the query fails and [`ErasureError::Receipt`] when the
    /// stored response does not decode.
    pub async fn status(
        &self,
        subject: &str,
        operation_id: Uuid,
    ) -> Result<Option<ErasureOutcome>, ErasureError> {
        let response: Option<Value> = sqlx::query_scalar(
            "SELECT response FROM erasure_operations WHERE id = $1 AND subject_hash = ANY($2)",
        )
        .bind(operation_id)
        .bind(self.subject_hashes(subject))
        .fetch_optional(&self.pool)
        .await?;
        response
            .map(serde_json::from_value)
            .transpose()
            .map_err(Into::into)
    }
    /// Locks the outbox row of `job_id` and returns its status.
    async fn lock_job_status(
        &self,
        connection: &mut PgConnection,
        job_id: Uuid,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1 FOR UPDATE")
            .bind(job_id)
            .fetch_optional(&mut *connection)
            .await
    }

    /// Makes a still pending job claimable now.
    async fn release_job(&self, job_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE job_outbox SET run_after = LEAST(run_after, $2) WHERE id = $1 AND status = 'pending'",
        )
        .bind(job_id)
        .bind(self.clock.now().to_sqlx())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes the outbox row of a job that finished in `transaction`.
    async fn delete_job(
        &self,
        connection: &mut PgConnection,
        job_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM job_outbox WHERE id = $1")
            .bind(job_id)
            .execute(&mut *connection)
            .await?;
        Ok(())
    }
    /// Completes an operation unless it failed: the ErasureSaga model has no step out of
    /// `failed`, so the update's `WHERE` refuses one.
    async fn complete(
        &self,
        connection: &mut PgConnection,
        operation_id: Uuid,
    ) -> Result<ErasureOutcome, ErasureError> {
        let outcome = ErasureOutcome {
            status: ErasureState::Completed,
            operation_id,
            completed_at: Some(self.clock.now()),
        };
        let response: Option<Value> = sqlx::query_scalar("UPDATE erasure_operations SET state = 'completed', completed_at = COALESCE(completed_at, $2), response = CASE WHEN state = 'completed' THEN response ELSE $3 END WHERE id = $1 AND state <> 'failed' RETURNING response")
            .bind(operation_id).bind(outcome.completed_at.map(ToSqlx::to_sqlx)).bind(serde_json::to_value(&outcome)?)
            .fetch_optional(&mut *connection).await?;
        let Some(response) = response else {
            return Err(self.refused_completion(connection, operation_id).await);
        };
        let completed: ErasureOutcome = serde_json::from_value(response)?;
        always!(
            completed.status == ErasureState::Completed && completed.operation_id == operation_id,
            "erasure.saga.steps_forward"
        );
        Ok(completed)
    }
    /// Names why `complete` changed no row: a failed operation, or none at all.
    async fn refused_completion(
        &self,
        connection: &mut PgConnection,
        operation_id: Uuid,
    ) -> ErasureError {
        let state: Result<Option<String>, sqlx::Error> =
            sqlx::query_scalar("SELECT state FROM erasure_operations WHERE id = $1")
                .bind(operation_id)
                .fetch_optional(connection)
                .await;
        match state {
            Ok(Some(state)) if state == "failed" => ErasureError::OperationFailed,
            Ok(_) => ErasureError::Database(sqlx::Error::RowNotFound),
            Err(error) => ErasureError::Database(error),
        }
    }
    async fn fail(&self, operation_id: Uuid) -> Result<bool, ErasureError> {
        let failed = sqlx::query("UPDATE erasure_operations SET state = 'failed', response = jsonb_build_object('status', 'failed', 'operationId', id) WHERE id = $1 AND state = 'pending'")
            .bind(operation_id)
            .execute(&self.pool)
            .await?;
        Ok(failed.rows_affected() > 0)
    }
}
/// Takes one advisory lock per hash in ascending key order, so processes on old and new key
/// rings still exclude each other during a rotation without deadlocking.
async fn lock_all(connection: &mut PgConnection, hashes: &[Vec<u8>]) -> Result<(), sqlx::Error> {
    let mut keys = hashes
        .iter()
        .map(|hash| {
            hash.first_chunk::<8>()
                .map(|bytes| i64::from_be_bytes(*bytes))
                .ok_or_else(|| {
                    sqlx::Error::Protocol("advisory lock hash is shorter than 8 bytes".into())
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    keys.sort_unstable();
    keys.dedup();
    for key in keys {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(key)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}
/// Axum handler helper. Call after authentication to reject fenced sessions early.
///
/// The check takes no lock: an erase can commit between this check and a later write.
/// Product writes must still run inside [`PostgresErasureStore::begin_guarded_write`] or
/// call [`PostgresErasureStore::guard_subject`] in their own transaction.
///
/// # Errors
///
/// [`ErasureError::ProfileErased`] when the session is fenced, and
/// [`ErasureError::Database`] when the fence query fails.
pub async fn reject_fenced_subject(
    store: &PostgresErasureStore<impl Clock>,
    subject: &str,
    authenticated_at: Option<Timestamp>,
) -> Result<(), ErasureError> {
    if store.is_fenced(subject, authenticated_at).await? {
        Err(ErasureError::ProfileErased)
    } else {
        Ok(())
    }
}
