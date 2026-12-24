//! The PostgreSQL erasure store. Products apply the reference migrations.

mod hash_rows;
mod operator;
mod port;
mod scoped;

use baukit_core::clock::{Clock, SystemClock};
use baukit_credential_vault::managed::RingKeys;
use baukit_trace::always;
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub use hash_rows::ErasureHashRows;
pub use port::PgUnitOfWork;
pub(crate) use scoped::ScopedWrites;

use crate::hash::{
    ERASURE_HASH_RING, ErasureHashKeys, KeyedHash, SUBJECT_DOMAIN, active_hash, every_hash,
    lock_id, subject_lock_ids,
};
use crate::store::validate_subject;
use crate::trace::{ErasureTrace, Event};
use crate::{ErasureError, ErasureOutcome, ErasureState};

/// Mirrored by [`crate::kernel::fence_rejects`]; keep both in step. `$1` is every hash of
/// the subject, one per key of the ring.
pub const REJECTED_SESSION_SQL: &str = "SELECT EXISTS (
    SELECT 1 FROM erasure_fences AS fence
    WHERE fence.subject_hash = ANY($1) AND (
        $2::timestamptz IS NULL OR $2 <= fence.erased_at OR EXISTS (
            SELECT 1 FROM erasure_operations AS operation
            WHERE operation.subject_hash = ANY($1) AND operation.state <> 'completed'
        )
    )
)";
/// One snapshot for the ring and the rows. A fence moves to the active key when its subject erases
/// again, so two snapshots could show neither the old fence nor the key of the new one.
const SNAPSHOT_SQL: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY";

/// A subject that an erasure fenced, as [`PostgresErasureStore::lock_and_find_erased`] returns it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ErasedSubject<'a> {
    /// The subject as it was passed.
    pub subject: &'a str,
    /// Whether the information is from before the latest erasure, or that erasure is unfinished.
    pub outdated: bool,
}

/// PostgreSQL receipt and fence store. Products apply the reference migration.
#[derive(Clone)]
pub struct PostgresErasureStore<C = SystemClock> {
    pool: PgPool,
    clock: C,
    keys: ErasureHashKeys,
    trace: ErasureTrace,
}
impl PostgresErasureStore {
    /// Keeps receipts and fences in `pool` and hashes with `keys`, whose ring is in the same
    /// database.
    #[must_use]
    pub fn new(pool: PgPool, keys: ErasureHashKeys) -> Self {
        crate::metrics::describe();
        Self {
            pool,
            clock: SystemClock,
            keys,
            trace: ErasureTrace::disabled(),
        }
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
    /// Stores the pending `outcome` and fences the subject at the clock's now. The fence under the
    /// active key replaces those under other keys, so a subject keeps one fence and an old key
    /// loses a row. The caller holds the subject lock.
    async fn insert_operation(
        &self,
        connection: &mut PgConnection,
        keys: &RingKeys,
        subject: &str,
        key_hash: &KeyedHash,
        outcome: &ErasureOutcome,
    ) -> Result<(), ErasureError> {
        let subject_hash = active_hash(keys, SUBJECT_DOMAIN, subject)?;
        sqlx::query("INSERT INTO erasure_operations (id, subject_hash, key_hash, ring, key_version, state, response) VALUES ($1, $2, $3, $4, $5, 'pending', $6)")
            .bind(outcome.operation_id).bind(&subject_hash.bytes).bind(&key_hash.bytes)
            .bind(ERASURE_HASH_RING).bind(key_hash.version)
            .bind(serde_json::to_value(outcome)?)
            .execute(&mut *connection).await?;
        self.insert_fence(connection, keys, subject).await
    }
    async fn insert_fence(
        &self,
        connection: &mut PgConnection,
        keys: &RingKeys,
        subject: &str,
    ) -> Result<(), ErasureError> {
        let subject_hash = active_hash(keys, SUBJECT_DOMAIN, subject)?;
        sqlx::query(
            "DELETE FROM erasure_fences WHERE subject_hash = ANY($1) AND subject_hash <> $2",
        )
        .bind(every_hash(keys, SUBJECT_DOMAIN, subject))
        .bind(&subject_hash.bytes)
        .execute(&mut *connection)
        .await?;
        sqlx::query("INSERT INTO erasure_fences (subject_hash, ring, key_version, erased_at) VALUES ($1, $2, $3, $4) ON CONFLICT (subject_hash) DO UPDATE SET erased_at = $4")
            .bind(&subject_hash.bytes)
            .bind(ERASURE_HASH_RING)
            .bind(subject_hash.version)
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
    /// The managed keys of the ring, for example to request a rotation.
    #[must_use]
    pub const fn hash_keys(&self) -> &ErasureHashKeys {
        &self.keys
    }
    /// The hash of `subject` under every key of the ring, in ascending order of the key version.
    ///
    /// Compare a row with all of them. The result does not say which one is under the active key,
    /// and the last one is not always it, because a rotation adds the next key before that key is
    /// active.
    ///
    /// # Errors
    ///
    /// [`ErasureError::HashKeys`] when the hash keys do not load.
    pub async fn subject_hashes(&self, subject: &str) -> Result<Vec<Vec<u8>>, ErasureError> {
        let mut connection = self.pool.acquire().await?;
        let keys = self.opened_keys(&mut connection).await?;
        Ok(every_hash(&keys, SUBJECT_DOMAIN, subject))
    }
    /// Every key of the ring as `connection` sees it. Take the lock on the value first.
    async fn opened_keys(&self, connection: &mut PgConnection) -> Result<RingKeys, ErasureError> {
        Ok(self.keys.managed().lookup_keys_on(connection).await?)
    }
    /// Locks every one of `subjects` until the transaction of `connection` ends, in the order that
    /// every caller of this method shares. A transaction that fences or erases more than one
    /// subject calls this once, before any other subject lock and before it locks a row. Otherwise
    /// two transactions that name the same subjects can wait for each other.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Database`] when a lock query fails.
    pub async fn lock_subjects(
        &self,
        connection: &mut PgConnection,
        subjects: &[&str],
    ) -> Result<(), ErasureError> {
        for id in subject_lock_ids(subjects) {
            lock_id_on(connection, id).await?;
        }
        Ok(())
    }
    /// Fences `subject` at the clock's now, in the transaction of `connection`. Every session that
    /// signed in until then is rejected, as after an erasure, and nothing else is erased.
    ///
    /// Use it for a further subject in a transaction that the product runs itself, such as an
    /// operator erasure. Call [`Self::lock_subjects`] with all its subjects first.
    /// [`crate::ErasureService::erase`] does both for [`crate::ProductErasure::further_subjects`].
    ///
    /// # Errors
    ///
    /// [`ErasureError::Configuration`] for an empty subject, [`ErasureError::InvalidSubject`]
    /// for any other subject the kernel rejects, [`ErasureError::HashKeys`] when the hash keys do
    /// not load, and [`ErasureError::Database`] when locking or writing the fence fails.
    pub async fn fence_subject(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<(), ErasureError> {
        validate_subject(subject)?;
        self.lock_subject(connection, subject).await?;
        let keys = self.opened_keys(connection).await?;
        self.insert_fence(connection, &keys, subject).await
    }
    async fn lock_subject(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<(), ErasureError> {
        lock_id_on(connection, lock_id(SUBJECT_DOMAIN, subject)).await
    }
    /// Locks subject resolution against erasure and checks this session in the same transaction.
    /// Admission requires a login after the fence and no unfinished erasure operations.
    ///
    /// # Errors
    ///
    /// [`ErasureError::ProfileErased`] when the session is fenced, [`ErasureError::HashKeys`] when
    /// the hash keys do not load, and [`ErasureError::Database`] when locking or the fence query fails.
    pub async fn guard_subject(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        self.trace.tracer().prepare(&self.pool).await?;
        self.lock_for_request(transaction, subject).await?;
        self.admit(transaction, subject, authenticated_at).await
    }
    /// Checks this session under the subject lock, which `connection` holds.
    async fn admit(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        let tracer = self.trace.tracer();
        match self
            .refuse_fenced(connection, subject, authenticated_at)
            .await
        {
            Ok(()) => {
                tracer
                    .emit(connection, subject, Event::request_guarded())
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
    /// Locks `subject` until the transaction of `connection` ends, and answers whether an erasure
    /// ever fenced it. A later sign-in does not change the answer.
    ///
    /// Use it for a write that no session asked for, such as an event of another service. Such a
    /// write may update rows of a subject that signed in again, but it must not create the first
    /// one: nothing tells it whether the person came back.
    ///
    /// # Errors
    ///
    /// [`ErasureError::HashKeys`] when the hash keys do not load, and [`ErasureError::Database`]
    /// when locking or the fence query fails.
    pub async fn lock_and_check_erased(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<bool, ErasureError> {
        self.lock_subject(connection, subject).await?;
        self.fenced(connection, subject, None).await
    }
    /// Locks all `subjects` in the order of [`Self::lock_subjects`] until the transaction of
    /// `connection` ends, and returns those that an erasure ever fenced, in the given order.
    ///
    /// Use it for a write that no session asked for and that names several subjects. `known_at`
    /// is the time of the information to write. [`ErasedSubject::outdated`] compares it with the
    /// erasure like the login time of a session. A subject that is not outdated may still have
    /// stayed away since, see [`Self::lock_and_check_erased`].
    ///
    /// # Errors
    ///
    /// [`ErasureError::HashKeys`] when the hash keys do not load, and [`ErasureError::Database`]
    /// when locking or the fence query fails.
    pub async fn lock_and_find_erased<'a>(
        &self,
        connection: &mut PgConnection,
        subjects: &[&'a str],
        known_at: Timestamp,
    ) -> Result<Vec<ErasedSubject<'a>>, ErasureError> {
        self.lock_subjects(connection, subjects).await?;
        let keys = self.opened_keys(connection).await?;
        let hashed: Vec<_> = subjects
            .iter()
            .map(|subject| (*subject, every_hash(&keys, SUBJECT_DOMAIN, subject)))
            .collect();
        let wanted: Vec<_> = hashed.iter().flat_map(|(_, hashes)| hashes).collect();
        let fenced: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT subject_hash FROM erasure_fences WHERE subject_hash = ANY($1)",
        )
        .bind(wanted)
        .fetch_all(&mut *connection)
        .await?;
        let mut erased = Vec::new();
        for (subject, hashes) in hashed {
            if hashes.iter().any(|hash| fenced.contains(hash)) {
                let outdated = rejected(connection, &hashes, Some(known_at)).await?;
                erased.push(ErasedSubject { subject, outdated });
            }
        }
        Ok(erased)
    }
    async fn guard(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        self.lock_subject(connection, subject).await?;
        self.refuse_fenced(connection, subject, authenticated_at)
            .await
    }
    async fn refuse_fenced(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        let fenced = self.fenced(connection, subject, authenticated_at).await?;
        if fenced {
            Err(ErasureError::ProfileErased)
        } else {
            Ok(())
        }
    }
    async fn fenced(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<bool, ErasureError> {
        let keys = self.opened_keys(connection).await?;
        let hashes = every_hash(&keys, SUBJECT_DOMAIN, subject);
        Ok(rejected(connection, &hashes, authenticated_at).await?)
    }
    /// Begins a product write transaction that already holds the subject lock and passed the
    /// fence. Run every product write for an authenticated subject through it: an erase
    /// that commits first rejects the write, and an erase that starts later waits for the
    /// write to commit and then deletes its rows.
    ///
    /// # Errors
    ///
    /// [`ErasureError::ProfileErased`] when the session is fenced, [`ErasureError::HashKeys`] when
    /// the hash keys do not load, and [`ErasureError::Database`] when the transaction, lock or fence query fails.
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
    /// [`ErasureError::HashKeys`] when the hash keys do not load, and [`ErasureError::Database`]
    /// when the fence query fails.
    pub async fn is_fenced(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<bool, ErasureError> {
        let mut snapshot = self.pool.begin_with(SNAPSHOT_SQL).await?;
        let fenced = self
            .fenced(&mut snapshot, subject, authenticated_at)
            .await?;
        snapshot.commit().await?;
        Ok(fenced)
    }
    /// Subject-authorized status lookup. Unknown and foreign operations both return None.
    ///
    /// # Errors
    ///
    /// [`ErasureError::HashKeys`] when the hash keys do not load, [`ErasureError::Database`] when
    /// the query fails and [`ErasureError::Receipt`] when the stored response does not decode.
    pub async fn status(
        &self,
        subject: &str,
        operation_id: Uuid,
    ) -> Result<Option<ErasureOutcome>, ErasureError> {
        let mut snapshot = self.pool.begin_with(SNAPSHOT_SQL).await?;
        let keys = self.opened_keys(&mut snapshot).await?;
        let response: Option<Value> = sqlx::query_scalar(
            "SELECT response FROM erasure_operations WHERE id = $1 AND subject_hash = ANY($2)",
        )
        .bind(operation_id)
        .bind(every_hash(&keys, SUBJECT_DOMAIN, subject))
        .fetch_optional(&mut *snapshot)
        .await?;
        snapshot.commit().await?;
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
    /// Completes an operation unless it failed: in the ErasureSaga model only an operator
    /// requeue leaves `failed`, so the update's `WHERE` refuses one.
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
}
/// Whether the fence of the subject with `hashes` rejects a session from `authenticated_at`.
async fn rejected(
    connection: &mut PgConnection,
    hashes: &[Vec<u8>],
    authenticated_at: Option<Timestamp>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(REJECTED_SESSION_SQL)
        .bind(hashes)
        .bind(authenticated_at.map(ToSqlx::to_sqlx))
        .fetch_one(connection)
        .await
}
/// Serializes every transaction on one subject or idempotency key until the caller's ends.
async fn lock_id_on(connection: &mut PgConnection, id: i64) -> Result<(), ErasureError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(id)
        .execute(connection)
        .await?;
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
/// [`ErasureError::ProfileErased`] when the session is fenced, [`ErasureError::HashKeys`] when the
/// hash keys do not load, and [`ErasureError::Database`] when the fence query fails.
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
