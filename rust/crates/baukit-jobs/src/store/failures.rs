//! Jobs that a store statement ended as failed outside [`crate::JobStore::record_failure`].

use sqlx::{Row as _, postgres::PgRow};
use uuid::Uuid;

use crate::{StoreError, failure_log::FailedAttempt};

/// [`super::trace::lease_state_columns`] and what the log line of a failed job needs. `$cause` is
/// the SQL expression of the error to log.
macro_rules! ended_job_columns {
    () => {
        $crate::store::failures::ended_job_columns!("last_error")
    };
    ($cause:literal) => {
        concat!(
            $crate::store::trace::lease_state_columns!(),
            ", job_type, max_attempts, ",
            $cause,
            " AS failure_cause"
        )
    };
}
pub(super) use ended_job_columns;

const FAILED: &str = "failed";

pub(super) struct FailedJob {
    id: Uuid,
    job_type: String,
    attempts: i32,
    max_attempts: i32,
    cause: Option<String>,
}

impl FailedJob {
    /// The job of a row with [`ended_job_columns`] when it ended as failed. A trigger can fail a
    /// job that the statement cancelled.
    pub(super) fn of(row: &PgRow) -> Result<Option<Self>, StoreError> {
        if row.try_get::<&str, _>("status")? != FAILED {
            return Ok(None);
        }
        Ok(Some(Self {
            id: row.try_get("id")?,
            job_type: row.try_get("job_type")?,
            attempts: row.try_get("attempts")?,
            max_attempts: row.try_get("max_attempts")?,
            cause: row.try_get("failure_cause")?,
        }))
    }

    pub(super) fn all_of(rows: &[PgRow]) -> Result<Vec<Self>, StoreError> {
        rows.iter()
            .filter_map(|row| Self::of(row).transpose())
            .collect()
    }

    /// Call it after the transaction of the row committed.
    pub(super) fn log(&self) {
        FailedAttempt {
            job_id: self.id,
            job_kind: &self.job_type,
            attempt: i64::from(self.attempts),
            max_attempts: i64::from(self.max_attempts),
            error: self.cause.as_deref().unwrap_or_default(),
        }
        .log_final();
    }
}
