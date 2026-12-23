use std::{num::NonZeroU32, time::Duration};

use axum::http::StatusCode;
use baukit_core::{
    maintenance::{PURGE_BATCH, PurgeBatch, Purges},
    savepoint::Savepoint,
};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use sqlx::{PgConnection, PgExecutor, PgPool};

use super::{
    ClaimError, Claimed, IdempotencyError, IdempotencyReceipts, ReceiptClaim, ReceiptRequest,
    ReceiptRetention, StoredAnswer, receipts::Found,
};

/// The table of [`PostgresIdempotencyReceipts`]. Copy it into the product's migrations.
///
/// Add a foreign key to your owner table when a claim can run while its owner is erased and the
/// handler does not write in `baukit_erasure::begin_fenced_write`. The README shows both.
pub const POSTGRES_IDEMPOTENCY_RECEIPTS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0001_baukit_http_idempotency_receipts.sql");

const DEFAULT_CLAIM_WAIT: Duration = Duration::from_secs(5);
const LOCK_NOT_AVAILABLE: &str = "55P03";

/// [`IdempotencyReceipts`] in PostgreSQL. The connection is the transaction that holds the effect.
///
/// A claim waits for a parallel request with the same key until that one commits or rolls back. After
/// [`with_claim_wait`](Self::with_claim_wait), 5 seconds by default, it gives up with
/// [`IdempotencyError::InProgress`]. It runs in a savepoint with a `lock_timeout` of its own, so the
/// transaction accepts more statements after a refusal, and they run with the `lock_timeout` from
/// before the claim.
///
/// Claim before the statements of the handler that take locks. Two requests with one key otherwise
/// lock the same rows in a different order.
///
/// Use `READ COMMITTED`. Under `REPEATABLE READ` and `SERIALIZABLE` a claim that waited for a parallel
/// request ends with the serialization failure `40001` in [`ClaimError::Store`]. The effect still
/// happens once, and the caller has to repeat the transaction.
#[derive(Clone, Copy, Debug)]
pub struct PostgresIdempotencyReceipts {
    retention: ReceiptRetention,
    claim_wait: Duration,
}

impl Default for PostgresIdempotencyReceipts {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(sqlx::FromRow)]
struct ReceiptRow {
    fingerprint_matches: bool,
    finished: bool,
    status: Option<i16>,
    body: Option<Vec<u8>>,
    expires_at: SqlTimestamp,
}

impl ReceiptRow {
    fn found(self) -> Result<Found, sqlx::Error> {
        let answer = self
            .status
            .zip(self.body)
            .map(|(status, body)| stored_answer(status, body))
            .transpose()?;
        Ok(Found {
            fingerprint_matches: self.fingerprint_matches,
            finished: self.finished,
            expires_at: self.expires_at.to_jiff(),
            answer,
        })
    }
}

fn stored_answer(status: i16, body: Vec<u8>) -> Result<StoredAnswer, sqlx::Error> {
    let status = u16::try_from(status).map_err(|error| sqlx::Error::Decode(error.into()))?;
    let status = StatusCode::from_u16(status).map_err(|error| sqlx::Error::Decode(error.into()))?;
    StoredAnswer::new(status, body).map_err(|error| sqlx::Error::Decode(error.into()))
}

fn claim_error(error: sqlx::Error) -> ClaimError<sqlx::Error> {
    let timed_out = error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| code == LOCK_NOT_AVAILABLE);
    if timed_out {
        IdempotencyError::InProgress.into()
    } else {
        ClaimError::Store(error)
    }
}

impl PostgresIdempotencyReceipts {
    /// Creates a store with the default retention and claim wait.
    #[must_use]
    pub fn new() -> Self {
        Self {
            retention: ReceiptRetention::default(),
            claim_wait: DEFAULT_CLAIM_WAIT,
        }
    }

    /// Sets how long receipts answer and refuse.
    #[must_use]
    pub const fn with_retention(mut self, retention: ReceiptRetention) -> Self {
        self.retention = retention;
        self
    }

    /// Sets how long a claim waits for a parallel request with the same key. PostgreSQL counts whole
    /// milliseconds, and a shorter wait counts as one.
    #[must_use]
    pub const fn with_claim_wait(mut self, wait: Duration) -> Self {
        self.claim_wait = wait;
        self
    }

    async fn claim_with_timeout(
        &self,
        connection: &mut PgConnection,
        request: &ReceiptRequest,
        now: Timestamp,
    ) -> Result<Claimed, ClaimError<sqlx::Error>> {
        let before = limit_lock_wait(connection, self.claim_wait)
            .await
            .map_err(ClaimError::Store)?;
        let claimed = self.claim_row(connection, request, now).await?;
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(before)
            .execute(connection)
            .await
            .map_err(ClaimError::Store)?;
        Ok(claimed)
    }

    async fn claim_row(
        &self,
        connection: &mut PgConnection,
        request: &ReceiptRequest,
        now: Timestamp,
    ) -> Result<Claimed, ClaimError<sqlx::Error>> {
        if self
            .insert_or_lock(connection, request, now)
            .await
            .map_err(claim_error)?
        {
            return Ok(Claimed::Fresh(ReceiptClaim {
                request: request.clone(),
            }));
        }
        let found = read_locked(connection, request)
            .await
            .and_then(ReceiptRow::found)
            .map_err(ClaimError::Store)?;
        Ok(found.replay(now)?)
    }

    /// Returns true when the key is fresh. Otherwise the statement locked the receipt, so that no
    /// purge can delete it before the transaction ends.
    async fn insert_or_lock(
        &self,
        connection: &mut PgConnection,
        request: &ReceiptRequest,
        now: Timestamp,
    ) -> Result<bool, sqlx::Error> {
        let deadlines = self.retention.deadlines(now);
        let written = sqlx::query(
            "INSERT INTO baukit_idempotency_receipts AS receipt
                 (owner, operation, key_digest, fingerprint, expires_at, forget_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (owner, operation, key_digest) DO UPDATE
                 SET fingerprint = EXCLUDED.fingerprint,
                     finished = false,
                     status = NULL,
                     body = NULL,
                     expires_at = EXCLUDED.expires_at,
                     forget_at = EXCLUDED.forget_at
                 WHERE receipt.owner = $1 AND receipt.forget_at <= $7",
        )
        .bind(&request.id.owner)
        .bind(&request.id.operation)
        .bind(request.id.key_digest.as_slice())
        .bind(request.fingerprint.as_slice())
        .bind(deadlines.expires_at.to_sqlx())
        .bind(deadlines.forget_at.to_sqlx())
        .bind(now.to_sqlx())
        .execute(connection)
        .await?
        .rows_affected();
        Ok(written == 1)
    }
}

async fn limit_lock_wait(
    connection: &mut PgConnection,
    wait: Duration,
) -> Result<String, sqlx::Error> {
    let millis = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX).max(1);
    let (before, _): (String, String) = sqlx::query_as(
        "WITH before AS MATERIALIZED (SELECT current_setting('lock_timeout') AS value)
         SELECT before.value, set_config('lock_timeout', $1, true) FROM before",
    )
    .bind(format!("{millis}ms"))
    .fetch_one(connection)
    .await?;
    Ok(before)
}

async fn read_locked(
    connection: &mut PgConnection,
    request: &ReceiptRequest,
) -> Result<ReceiptRow, sqlx::Error> {
    sqlx::query_as(
        "SELECT fingerprint = $4 AS fingerprint_matches, finished, status, body, expires_at
         FROM baukit_idempotency_receipts
         WHERE owner = $1 AND operation = $2 AND key_digest = $3",
    )
    .bind(&request.id.owner)
    .bind(&request.id.operation)
    .bind(request.id.key_digest.as_slice())
    .bind(request.fingerprint.as_slice())
    .fetch_one(connection)
    .await
}

impl IdempotencyReceipts for PostgresIdempotencyReceipts {
    type Connection = PgConnection;
    type Error = sqlx::Error;

    async fn claim(
        &self,
        connection: &mut PgConnection,
        request: &ReceiptRequest,
        now: Timestamp,
    ) -> Result<Claimed, ClaimError<sqlx::Error>> {
        let mut savepoint = Savepoint::open(connection)
            .await
            .map_err(ClaimError::Store)?;
        let claimed = self
            .claim_with_timeout(savepoint.connection(), request, now)
            .await;
        savepoint.close(claimed, ClaimError::Store).await
    }

    async fn finish(
        &self,
        connection: &mut PgConnection,
        claim: ReceiptClaim,
        answer: &StoredAnswer,
    ) -> Result<(), sqlx::Error> {
        let id = &claim.request.id;
        let status = i16::try_from(answer.status().as_u16())
            .map_err(|error| sqlx::Error::Encode(error.into()))?;
        let finished = sqlx::query(
            "UPDATE baukit_idempotency_receipts SET finished = true, status = $4, body = $5
             WHERE owner = $1 AND operation = $2 AND key_digest = $3 AND NOT finished",
        )
        .bind(&id.owner)
        .bind(&id.operation)
        .bind(id.key_digest.as_slice())
        .bind(status)
        .bind(answer.body())
        .execute(connection)
        .await?
        .rows_affected();
        if finished == 1 {
            Ok(())
        } else {
            Err(sqlx::Error::RowNotFound)
        }
    }
}

/// Clears one batch of answers that expired at `now`. The rows stay and refuse their keys.
///
/// Returns the number of cleared answers. It skips locked rows.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_idempotency_answers<'e, E>(
    executor: E,
    now: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let cleared = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT owner, operation, key_digest FROM baukit_idempotency_receipts
             WHERE expires_at <= $1 AND status IS NOT NULL
             ORDER BY expires_at, owner, operation, key_digest
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         UPDATE baukit_idempotency_receipts SET status = NULL, body = NULL
         WHERE (owner, operation, key_digest) IN (SELECT owner, operation, key_digest FROM batch)",
    )
    .bind(now.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected();
    Ok(cleared)
}

/// Deletes one batch of receipts whose keys may be forgotten at `now`.
///
/// Returns the number of deleted rows. It skips locked rows.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_idempotency_receipts<'e, E>(
    executor: E,
    now: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT owner, operation, key_digest FROM baukit_idempotency_receipts
             WHERE forget_at <= $1
             ORDER BY forget_at, owner, operation, key_digest
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         DELETE FROM baukit_idempotency_receipts
         WHERE (owner, operation, key_digest) IN (SELECT owner, operation, key_digest FROM batch)",
    )
    .bind(now.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected();
    Ok(deleted)
}

/// Deletes the receipts of `owner`, for an erasure. Returns the number of deleted rows.
///
/// A claim that has not committed is not visible to this statement. Its receipt stays unless the
/// owner's fence or a foreign key stops the claim, as the README shows.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_idempotency_receipts<'e, E>(
    executor: E,
    owner: &str,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM baukit_idempotency_receipts WHERE owner = $1")
        .bind(owner)
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

/// The purge of `baukit_idempotency_receipts` for the maintenance run. One batch clears expired
/// answers and deletes forgotten receipts.
#[must_use]
pub fn idempotency_purges(pool: &PgPool) -> Purges {
    let pool = pool.clone();
    Purges::new().with("baukit_idempotency_receipts", move |now| {
        let pool = pool.clone();
        async move {
            let deleted = purge_idempotency_receipts(&pool, now, PURGE_BATCH).await?;
            let cleared = purge_idempotency_answers(&pool, now, PURGE_BATCH).await?;
            Ok::<_, sqlx::Error>(PurgeBatch {
                deleted,
                more: PurgeBatch::of(deleted, PURGE_BATCH).more
                    || PurgeBatch::of(cleared, PURGE_BATCH).more,
                findings: 0,
            })
        }
    })
}
