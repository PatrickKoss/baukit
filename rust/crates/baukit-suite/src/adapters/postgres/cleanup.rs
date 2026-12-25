use super::{invalid, lock_owner, outbox::enqueue_revoke};
use crate::domain::*;
use crate::ports::*;
use baukit_jobs::PostgresJobStore;
use baukit_runtime::answer_limit::{answered, in_transaction};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// How long one statement of the cleanup may take. It reads the finished jobs of all links, so its
/// time grows with `job_outbox`.
pub(super) const STATEMENT_LIMIT: Duration = Duration::from_mins(5);

/// Runs one cleanup pass and waits at most `limit` for each answer. The pass locks owners one by
/// one, so it has no limit as a whole. Every delete goes by age, so a pass whose `COMMIT` got no
/// answer can run again.
pub(super) async fn run(
    pool: &PgPool,
    now: Timestamp,
    limit: Duration,
) -> Result<SuiteCleanupOutcome, SuiteStoreError> {
    let jobs = PostgresJobStore::new(pool.clone());
    in_transaction(pool, limit, async |connection| {
        cleanup_in_transaction(connection, &jobs, now, limit).await
    })
    .await
}

/// Does nothing while another replica holds the cleanup lock.
async fn cleanup_in_transaction(
    tx: &mut sqlx::PgConnection,
    jobs: &PostgresJobStore,
    now: Timestamp,
    limit: Duration,
) -> Result<SuiteCleanupOutcome, SuiteStoreError> {
    let lock = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('baukit_suite.cleanup',0))",
    )
    .fetch_one(&mut *tx);
    let acquired: bool = answered(limit, lock).await?;
    if !acquired {
        return Ok(SuiteCleanupOutcome::default());
    }
    let owners = lock_cleanup_owners(tx, now, limit).await?;
    let links = sqlx::query_scalar(
        "SELECT id FROM suite_links WHERE user_id=ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(&owners)
    .fetch_all(&mut *tx);
    let links: Vec<Uuid> = answered(limit, links).await?;
    let (requests, codes) = delete_expired_requests(tx, now, &owners, limit).await?;
    let revoked_links = delete_revoked_links(tx, now, &owners, limit).await?;
    let unused_links = revoke_unused_links(tx, jobs, now, &owners, limit).await?;
    let terminal_jobs = delete_terminal_jobs(tx, now, &links, limit).await?;
    Ok(SuiteCleanupOutcome {
        requests,
        codes,
        revoked_links,
        unused_links,
        terminal_jobs,
    })
}

/// The oldest withheld event that a replay can still send. A link whose newest withheld event is
/// older has nothing left to replay.
fn replayable_since(now: Timestamp) -> Timestamp {
    now - SignedDuration::from_hours(24 * i64::from(SUITE_MAX_REPLAY_DAYS))
}

/// Locks and returns every owner with rows the cleanup pass may change.
async fn lock_cleanup_owners(
    tx: &mut sqlx::PgConnection,
    now: Timestamp,
    limit: Duration,
) -> Result<Vec<Uuid>, SuiteStoreError> {
    let owners = sqlx::query_scalar(
        r#"SELECT user_id FROM suite_link_requests WHERE expires_at<$1
        UNION SELECT user_id FROM suite_link_codes WHERE expires_at<$1
        UNION SELECT user_id FROM suite_links WHERE (status='revoked' AND revoked_at<$2)
            OR (status<>'revoked' AND created_at<$3 AND last_delivery_at IS NULL AND last_received_at IS NULL
                AND (last_withheld_at IS NULL OR last_withheld_at<$6))
        UNION SELECT l.user_id FROM suite_links l WHERE
            EXISTS(SELECT 1 FROM job_outbox j WHERE j.payload->>'link_id'=l.id::text
                AND j.job_type=ANY($5)
                AND j.status IN ('succeeded','failed','cancelled') AND j.updated_at<$4)
        ORDER BY user_id"#,
    )
    .bind((now - SignedDuration::from_hours(24)).to_sqlx())
    .bind((now - SignedDuration::from_hours(24 * 30)).to_sqlx())
    .bind((now - SignedDuration::from_hours(24 * 7)).to_sqlx())
    .bind((now - SignedDuration::from_hours(24 * SUITE_TERMINAL_JOB_RETENTION_DAYS)).to_sqlx())
    .bind(SUITE_JOB_TYPES.as_slice())
    .bind(replayable_since(now).to_sqlx())
    .fetch_all(&mut *tx);
    let owners: Vec<Uuid> = answered(limit, owners).await?;
    for owner in &owners {
        answered(limit, lock_owner(tx, *owner)).await?;
    }
    Ok(owners)
}

/// Deletes expired link requests and codes, returning both counts.
async fn delete_expired_requests(
    tx: &mut sqlx::PgConnection,
    now: Timestamp,
    owners: &[Uuid],
    limit: Duration,
) -> Result<(u64, u64), SuiteStoreError> {
    let requests =
        sqlx::query(r#"DELETE FROM suite_link_requests WHERE expires_at<$1 AND user_id=ANY($2)"#)
            .bind((now - SignedDuration::from_hours(24)).to_sqlx())
            .bind(owners)
            .execute(&mut *tx);
    let requests = answered(limit, requests).await?.rows_affected();
    let codes =
        sqlx::query(r#"DELETE FROM suite_link_codes WHERE expires_at<$1 AND user_id=ANY($2)"#)
            .bind((now - SignedDuration::from_hours(24)).to_sqlx())
            .bind(owners)
            .execute(&mut *tx);
    let codes = answered(limit, codes).await?.rows_affected();
    Ok((requests, codes))
}

/// Deletes links revoked more than 30 days ago with their jobs and returns their count.
async fn delete_revoked_links(
    tx: &mut sqlx::PgConnection,
    now: Timestamp,
    owners: &[Uuid],
    limit: Duration,
) -> Result<u64, SuiteStoreError> {
    let expired = sqlx::query_scalar(
        r#"SELECT id FROM suite_links WHERE user_id=ANY($2) AND status='revoked' AND revoked_at<$1
         ORDER BY id FOR UPDATE"#,
    )
    .bind((now - SignedDuration::from_hours(24 * 30)).to_sqlx())
    .bind(owners)
    .fetch_all(&mut *tx);
    let expired: Vec<Uuid> = answered(limit, expired).await?;
    let ids: Vec<String> = expired.iter().map(Uuid::to_string).collect();
    let jobs = sqlx::query(
        r#"DELETE FROM job_outbox WHERE id=ANY(ARRAY(SELECT id FROM job_outbox
        WHERE job_type=ANY($2) AND payload->>'link_id'=ANY($1) ORDER BY id FOR UPDATE))"#,
    )
    .bind(&ids)
    .bind(SUITE_JOB_TYPES.as_slice())
    .execute(&mut *tx);
    answered(limit, jobs).await?;
    let links = sqlx::query("DELETE FROM suite_links WHERE id=ANY($1)")
        .bind(&expired)
        .execute(&mut *tx);
    Ok(answered(limit, links).await?.rows_affected())
}

/// Revokes links that were never used, enqueues the revoke that tells the peer, and returns their
/// count.
async fn revoke_unused_links(
    tx: &mut sqlx::PgConnection,
    jobs: &PostgresJobStore,
    now: Timestamp,
    owners: &[Uuid],
    limit: Duration,
) -> Result<u64, SuiteStoreError> {
    let unused = sqlx::query_scalar(
        r#"UPDATE suite_links SET status='revoked', revoked_at=$1, updated_at=$1
        WHERE user_id=ANY($3) AND status<>'revoked' AND created_at<$2
        AND last_delivery_at IS NULL AND last_received_at IS NULL
        AND (last_withheld_at IS NULL OR last_withheld_at<$4)
        RETURNING id"#,
    )
    .bind(now.to_sqlx())
    .bind((now - SignedDuration::from_hours(24 * 7)).to_sqlx())
    .bind(owners)
    .bind(replayable_since(now).to_sqlx())
    .fetch_all(&mut *tx);
    let unused: Vec<Uuid> = answered(limit, unused).await?;
    for id in &unused {
        answered(limit, enqueue_revoke(jobs, tx, *id, now)).await?;
    }
    u64::try_from(unused.len()).map_err(invalid)
}

/// Deletes finished suite jobs past retention for the given links or for links that no longer exist.
async fn delete_terminal_jobs(
    tx: &mut sqlx::PgConnection,
    now: Timestamp,
    links: &[Uuid],
    limit: Duration,
) -> Result<u64, SuiteStoreError> {
    let linked_ids: Vec<String> = links.iter().map(Uuid::to_string).collect();
    let jobs = sqlx::query(
        r#"DELETE FROM job_outbox WHERE id=ANY(ARRAY(SELECT j.id FROM job_outbox j
        WHERE j.job_type=ANY($3)
        AND j.status IN ('succeeded','failed','cancelled') AND j.updated_at<$1
        AND (j.payload->>'link_id'=ANY($2)
            OR NOT EXISTS(SELECT 1 FROM suite_links l WHERE l.id::text=j.payload->>'link_id'))
        ORDER BY j.id FOR UPDATE OF j))"#,
    )
    .bind((now - SignedDuration::from_hours(24 * SUITE_TERMINAL_JOB_RETENTION_DAYS)).to_sqlx())
    .bind(&linked_ids)
    .bind(SUITE_JOB_TYPES.as_slice())
    .execute(&mut *tx);
    Ok(answered(limit, jobs).await?.rows_affected())
}

#[cfg(test)]
#[path = "cleanup/tests.rs"]
mod tests;
