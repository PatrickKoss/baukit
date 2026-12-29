//! The requests for archived activity, as the worker and the purge change them.

use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{AuditArchiveError, postgres_requests::stored_state, request_part::PartPlace};
use crate::{
    ACTIVITY_REQUEST_WINDOW, ACTIVITY_RESULT_LIFE, ActivityError, ActivityPeriod,
    ActivityRequestState, activity::REQUEST_DEADLINE,
};

const MIGRATION: &str = "0006_baukit_activity_requests.sql";

/// What a worker knows about a request.
#[derive(Debug)]
pub(super) struct RequestWork {
    pub(super) feed: Uuid,
    pub(super) account: Uuid,
    pub(super) period: ActivityPeriod,
    pub(super) state: ActivityRequestState,
    pub(super) notified: bool,
}

/// The tables of the requests and their results.
#[derive(Clone, Debug)]
pub(super) struct RequestTables {
    pool: PgPool,
}

type WorkColumns = (
    Uuid,
    Uuid,
    SqlxTimestamp,
    SqlxTimestamp,
    String,
    SqlxTimestamp,
    Option<SqlxTimestamp>,
    bool,
    SqlxTimestamp,
);

impl RequestTables {
    pub(super) async fn open(pool: PgPool) -> Result<Self, AuditArchiveError> {
        let complete: bool = sqlx::query_scalar(
            "SELECT to_regclass('baukit_activity_requests') IS NOT NULL \
             AND to_regclass('baukit_activity_request_parts') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await?;
        if !complete {
            return Err(AuditArchiveError::MissingMigration(MIGRATION));
        }
        Ok(Self { pool })
    }

    /// `None` after an erasure or a purge.
    pub(super) async fn work_of(
        &self,
        request: Uuid,
    ) -> Result<Option<RequestWork>, ActivityError> {
        let row: Option<WorkColumns> = sqlx::query_as(
            "SELECT request.feed, feed.owner_id, request.period_start, request.period_end, \
                    request.state, request.created_at, request.expires_at, \
                    request.notified_at IS NOT NULL, clock_timestamp() \
             FROM baukit_activity_requests AS request \
             JOIN baukit_activity_feeds AS feed ON feed.feed = request.feed \
             WHERE request.id = $1 AND feed.owner_kind = 'account'",
        )
        .bind(request)
        .fetch_optional(&self.pool)
        .await?;
        let Some((feed, account, from, to, state, created_at, expires_at, notified, now)) = row
        else {
            return Ok(None);
        };
        Ok(Some(RequestWork {
            feed,
            account,
            period: ActivityPeriod::new(from.to_jiff(), to.to_jiff())?,
            state: stored_state(&state, expires_at)?.at(created_at.to_jiff(), now.to_jiff()),
            notified,
        }))
    }

    /// Stores a part while the request is open. Returns whether it was. The lock on the request makes everybody
    /// who closes it wait for this part, so they find it when they delete the parts.
    pub(super) async fn store_part(
        &self,
        place: PartPlace,
        sealed: &[u8],
    ) -> Result<bool, ActivityError> {
        let stored = sqlx::query(
            "INSERT INTO baukit_activity_request_parts (request, result, part, sealed) \
             SELECT open.id, $2, $3, $4 FROM ( \
               SELECT id FROM baukit_activity_requests \
               WHERE id = $1 AND state = 'queued' FOR SHARE) AS open",
        )
        .bind(place.request)
        .bind(place.result)
        .bind(i64::from(place.number))
        .bind(sealed)
        .execute(&self.pool)
        .await?;
        Ok(stored.rows_affected() == 1)
    }

    /// Makes `result` the result of an open request that is not overdue, and deletes the parts of every other
    /// attempt. Returns whether it was open.
    pub(super) async fn finish(&self, request: Uuid, result: Uuid) -> Result<bool, ActivityError> {
        let mut transaction = self.pool.begin().await?;
        let finished = sqlx::query(
            "UPDATE baukit_activity_requests SET state = 'ready', result = $2, \
                    expires_at = clock_timestamp() + make_interval(secs => $3) \
             WHERE id = $1 AND state = 'queued' \
               AND created_at > clock_timestamp() - make_interval(secs => $4)",
        )
        .bind(request)
        .bind(result)
        .bind(ACTIVITY_RESULT_LIFE.as_secs_f64())
        .bind(REQUEST_DEADLINE.as_secs_f64())
        .execute(&mut *transaction)
        .await?;
        if finished.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "DELETE FROM baukit_activity_request_parts WHERE request = $1 AND result <> $2",
        )
        .bind(request)
        .bind(result)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Closes an open request without a result.
    pub(super) async fn fail(&self, request: Uuid) -> Result<(), ActivityError> {
        let mut transaction = self.pool.begin().await?;
        let failed = sqlx::query_scalar(
            "UPDATE baukit_activity_requests SET state = 'failed' \
             WHERE id = $1 AND state = 'queued' RETURNING id",
        )
        .bind(request)
        .fetch_all(&mut *transaction)
        .await?;
        delete_parts(&mut transaction, &failed).await?;
        transaction.commit().await?;
        Ok(())
    }

    pub(super) async fn record_notice(&self, request: Uuid) -> Result<(), ActivityError> {
        sqlx::query(
            "UPDATE baukit_activity_requests SET notified_at = clock_timestamp() \
             WHERE id = $1 AND state = 'ready'",
        )
        .bind(request)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Closes the open request of `feed` when it is overdue. Until then it refuses every other one.
pub(super) async fn fail_overdue_of(
    connection: &mut PgConnection,
    feed: Uuid,
) -> Result<(), sqlx::Error> {
    let failed = sqlx::query_scalar(
        "UPDATE baukit_activity_requests SET state = 'failed' \
         WHERE feed = $1 AND state = 'queued' \
           AND created_at <= clock_timestamp() - make_interval(secs => $2) RETURNING id",
    )
    .bind(feed)
    .bind(REQUEST_DEADLINE.as_secs_f64())
    .fetch_all(&mut *connection)
    .await?;
    delete_parts(connection, &failed).await
}

/// Runs after the statement that closed the requests, so it sees each part that they waited for.
async fn delete_parts(connection: &mut PgConnection, requests: &[Uuid]) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM baukit_activity_request_parts WHERE request = ANY ($1)")
        .bind(requests)
        .execute(connection)
        .await?;
    Ok(())
}

/// The purges of the requests for archived activity: results that expired, and requests older than
/// [`ACTIVITY_REQUEST_WINDOW`]. They use the clock of the database when it is behind the one of the run, because
/// it also decides which requests count.
#[must_use]
pub fn activity_request_purges(pool: PgPool) -> Purges {
    let requests = pool.clone();
    Purges::new()
        .with("baukit_activity_request_parts", move |now| {
            let pool = pool.clone();
            async move { purge_parts(&pool, now).await }
        })
        .with("baukit_activity_requests", move |now| {
            let pool = requests.clone();
            async move { purge_requests(&pool, now).await }
        })
}

async fn purge_parts(pool: &PgPool, now: Timestamp) -> Result<PurgeBatch, sqlx::Error> {
    let limit = i64::from(PURGE_BATCH.get());
    sqlx::query(
        "WITH overdue AS MATERIALIZED ( \
           SELECT id FROM baukit_activity_requests WHERE state = 'queued' \
             AND created_at <= least($1, clock_timestamp()) - make_interval(secs => $2) \
           LIMIT $3 FOR UPDATE SKIP LOCKED) \
         UPDATE baukit_activity_requests AS request SET state = 'failed' \
         FROM overdue WHERE request.id = overdue.id",
    )
    .bind(now.to_sqlx())
    .bind(REQUEST_DEADLINE.as_secs_f64())
    .bind(limit)
    .execute(pool)
    .await?;
    let deleted = sqlx::query(
        "WITH gone AS MATERIALIZED ( \
           SELECT part.request, part.result, part.part \
           FROM baukit_activity_request_parts AS part \
           JOIN baukit_activity_requests AS request ON request.id = part.request \
           WHERE request.state = 'failed' OR (request.state = 'ready' AND ( \
             request.result <> part.result \
             OR request.expires_at <= least($1, clock_timestamp()))) \
           LIMIT $2 FOR UPDATE OF part SKIP LOCKED) \
         DELETE FROM baukit_activity_request_parts AS part USING gone \
         WHERE (part.request, part.result, part.part) = (gone.request, gone.result, gone.part)",
    )
    .bind(now.to_sqlx())
    .bind(limit)
    .execute(pool)
    .await?;
    Ok(PurgeBatch::of(deleted.rows_affected(), PURGE_BATCH))
}

async fn purge_requests(pool: &PgPool, now: Timestamp) -> Result<PurgeBatch, sqlx::Error> {
    let deleted = sqlx::query(
        "WITH gone AS MATERIALIZED ( \
           SELECT id FROM baukit_activity_requests \
           WHERE created_at <= least($1, clock_timestamp()) - make_interval(secs => $2) \
           LIMIT $3 FOR UPDATE SKIP LOCKED) \
         DELETE FROM baukit_activity_requests AS request USING gone WHERE request.id = gone.id",
    )
    .bind(now.to_sqlx())
    .bind(ACTIVITY_REQUEST_WINDOW.as_secs_f64())
    .bind(i64::from(PURGE_BATCH.get()))
    .execute(pool)
    .await?;
    Ok(PurgeBatch::of(deleted.rows_affected(), PURGE_BATCH))
}
