use std::time::Duration;

use baukit_trace::{always, reachable};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, Postgres, Row as _, Transaction, postgres::PgRow};
use uuid::Uuid;

use super::PostgresJobStore;
use super::failures::ended_job_columns;
use super::trace::lease_state_columns;
use super::validation::{status_name, validate_worker_id};
use crate::{FailureDisposition, JobLease, JobStatus, ReleaseReason, StoreError};

macro_rules! owned_lease_predicate {
    ($claim:literal) => {
        concat!(
            "status = 'running' AND locked_by = $2 AND locked_until > $3 AND ($4 OR cancel_requested_at IS NULL) AND claims = ",
            $claim
        )
    };
}

pub(super) fn lease_deadline(now: Timestamp, lease_for: Duration) -> Result<Timestamp, StoreError> {
    if lease_for.is_zero() {
        return Err(StoreError::InvalidInput(
            "lease duration must be non-zero".to_owned(),
        ));
    }
    let lease_for = SignedDuration::try_from(lease_for)
        .map_err(|_| StoreError::InvalidInput("lease duration is out of range".to_owned()))?;
    now.checked_add(lease_for)
        .map_err(|_| StoreError::InvalidInput("lease deadline is out of range".to_owned()))
}

/// Returns the renewed row, or `None` when the lease no longer owns the job.
pub(super) async fn heartbeat_on(
    connection: &mut PgConnection,
    key: LeaseKey<'_>,
    locked_until: Timestamp,
    now: Timestamp,
) -> Result<Option<PgRow>, StoreError> {
    sqlx::query(concat!(
        "UPDATE job_outbox SET locked_until = $4 WHERE id = $1 AND status = 'running' AND locked_by = $2 AND locked_until > $3 AND claims = $5 RETURNING ",
        lease_state_columns!()
    ))
    .bind(key.job_id)
    .bind(key.worker_id)
    .bind(now.to_sqlx())
    .bind(locked_until.to_sqlx())
    .bind(key.claim)
    .fetch_optional(connection)
    .await
    .map_err(StoreError::database)
}

pub(super) async fn release_on(
    connection: &mut PgConnection,
    key: LeaseKey<'_>,
    run_after: Timestamp,
    reason: ReleaseReason,
    now: Timestamp,
) -> Result<Option<PgRow>, StoreError> {
    sqlx::query(concat!(
        "UPDATE job_outbox SET \
         status = CASE WHEN $5 AND attempts >= max_attempts THEN 'failed' ELSE 'pending' END, \
         run_after = CASE WHEN $5 AND attempts >= max_attempts THEN run_after ELSE $4 END, \
         attempts = CASE WHEN $5 THEN attempts ELSE GREATEST(attempts - 1, 0) END, \
         deferrals = CASE WHEN $6 THEN deferrals + 1 ELSE deferrals END, \
         failure_reason = CASE WHEN $5 AND attempts >= max_attempts THEN 'attempts_exhausted' ELSE NULL END, \
         last_error = CASE WHEN $5 AND attempts >= max_attempts THEN COALESCE(last_error, 'deferral_limit_reached') ELSE last_error END, \
         locked_by = NULL, locked_until = NULL, updated_at = GREATEST($3, created_at) \
         WHERE id = $1 AND status = 'running' AND locked_by = $2 AND locked_until > $3 AND cancel_requested_at IS NULL AND claims = $7 \
         RETURNING ",
        lease_state_columns!()
    ))
    .bind(key.job_id)
    .bind(key.worker_id)
    .bind(now.to_sqlx())
    .bind(run_after.to_sqlx())
    .bind(reason.consumes_attempt())
    .bind(reason.counts_deferral())
    .bind(key.claim)
    .fetch_optional(connection)
    .await
    .map_err(StoreError::database)
}

/// What a write that may put its job back to `pending` did with the row it returned.
pub(super) fn disposition_of(
    row: Option<&PgRow>,
) -> Result<Option<FailureDisposition>, StoreError> {
    row.map(|row| match row.try_get::<&str, _>("status")? {
        "pending" => Ok(FailureDisposition::Retry),
        "failed" => Ok(FailureDisposition::Failed),
        value => Err(StoreError::InvalidData(format!(
            "failure transition returned status `{value}`"
        ))),
    })
    .transpose()
}

/// Lease identity bound into an owned write.
pub(super) struct LeaseKey<'a> {
    pub(super) job_id: Uuid,
    pub(super) worker_id: &'a str,
    pub(super) claim: i64,
}

impl<'a> LeaseKey<'a> {
    pub(super) fn of(lease: &'a JobLease) -> Result<Self, StoreError> {
        Ok(Self {
            job_id: lease.job_id,
            worker_id: &lease.worker_id,
            claim: claim_param(lease.claim)?,
        })
    }
}

pub(super) fn claim_param(claim: u64) -> Result<i64, StoreError> {
    i64::try_from(claim)
        .map_err(|_| StoreError::InvalidInput("claim exceeds PostgreSQL BIGINT".to_owned()))
}

const CHECK_SQL: &str = concat!(
    "SELECT id FROM job_outbox WHERE id = $1 AND ",
    owned_lease_predicate!("$5")
);

const LOCKING_CHECK_SQL: &str = concat!(
    "SELECT id FROM job_outbox WHERE id = $1 AND ",
    owned_lease_predicate!("$5"),
    " FOR UPDATE"
);

async fn check_lease_on(
    connection: &mut PgConnection,
    sql: &'static str,
    key: LeaseKey<'_>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    sqlx::query_scalar::<_, Uuid>(sql)
        .bind(key.job_id)
        .bind(key.worker_id)
        .bind(now.to_sqlx())
        .bind(false)
        .bind(key.claim)
        .fetch_optional(connection)
        .await
        .map(|row| row.is_some())
        .map_err(StoreError::database)
}

/// Whether the row ended as succeeded in the attempt of `lease`.
pub(super) async fn completed_by_on(
    connection: &mut PgConnection,
    lease: &JobLease,
) -> Result<bool, StoreError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM job_outbox WHERE id = $1 AND status = 'succeeded' AND claims = $2)",
    )
    .bind(lease.job_id)
    .bind(claim_param(lease.claim)?)
    .fetch_one(connection)
    .await
    .map_err(StoreError::database)
}

/// Returns the row the owned-lease update changed, or `None` when the lease
/// no longer owns the job.
pub(super) async fn finish_on(
    connection: &mut PgConnection,
    key: LeaseKey<'_>,
    status: JobStatus,
    allow_cancellation: bool,
    now: Timestamp,
) -> Result<Option<PgRow>, StoreError> {
    let row = sqlx::query(concat!(
        "UPDATE job_outbox SET status = $6, locked_by = NULL, locked_until = NULL, cancel_requested_at = NULL, last_error = NULL, failure_reason = NULL, updated_at = GREATEST($3, created_at) WHERE id = $1 AND ",
        owned_lease_predicate!("$5"),
        " RETURNING ",
        ended_job_columns!()
    ))
    .bind(key.job_id)
    .bind(key.worker_id)
    .bind(now.to_sqlx())
    .bind(allow_cancellation)
    .bind(key.claim)
    .bind(status_name(status))
    .fetch_optional(connection)
    .await
    .map_err(StoreError::database)?;
    if let Some(row) = &row {
        let written: i64 = row.try_get("claims")?;
        always!(written == key.claim, "jobs.lease.write_by_latest_attempt", {
            lease_claim: key.claim,
            row_claims: written
        });
        reachable!("jobs.lease.owned_write");
    }
    Ok(row)
}

impl PostgresJobStore {
    /// Checks that `lease` still owns the job and locks its row until the
    /// transaction ends.
    ///
    /// Returns true only for a running job held by the lease's worker and
    /// claim, with a lease strictly later than `now` and no cancellation
    /// request. The lock keeps every other worker from claiming the job until
    /// commit, so a result can commit here and the job complete in a later
    /// transaction. It also holds up the lease renewal: end the transaction
    /// well within one lease, or use [`Self::check_lease_held_without_lock`].
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid worker id or claim number and
    /// [`StoreError::Database`] when the query fails.
    pub async fn check_lease_held_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        check_lease_on(transaction, LOCKING_CHECK_SQL, LeaseKey::of(lease)?, now).await
    }

    /// Checks that `lease` still owns the job, without locking its row.
    ///
    /// Applies the condition of [`Self::check_lease_held_in_transaction`], for
    /// a transaction that may outlast one lease. Renewal, cancellation and
    /// another worker's claim go on while it is open, so the answer can be out
    /// of date right after the call. Complete the job in this same transaction
    /// with [`Self::complete_lease_in_transaction`], and roll back when that
    /// returns false: nothing else keeps an attempt that lost its lease from
    /// writing a result.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid worker id or claim number and
    /// [`StoreError::Database`] when the query fails.
    pub async fn check_lease_held_without_lock(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        check_lease_on(transaction, CHECK_SQL, LeaseKey::of(lease)?, now).await
    }

    /// [`Self::complete_lease_in_transaction`] for work that a cancellation cannot undo: the job
    /// succeeds also when its cancellation was requested while it ran.
    ///
    /// Pair it with [`crate::JobHandler::finishes_despite_cancellation`]. It writes no JobLease
    /// trace event.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid worker id or claim number and
    /// [`StoreError::Database`] when the update fails.
    pub async fn complete_lease_despite_cancellation_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        validate_worker_id(&lease.worker_id)?;
        let key = LeaseKey::of(lease)?;
        let row = finish_on(transaction, key, JobStatus::Succeeded, true, now).await?;
        Ok(row.is_some())
    }
}
