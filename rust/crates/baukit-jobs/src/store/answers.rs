use std::time::Duration;

use baukit_runtime::answer_limit::{ANSWER_LIMIT, answered, answered_on};
use sqlx::{PgConnection, PgPool};

use super::Tracer;
use crate::StoreError;

/// The limit of one purge batch, which may read many rows. The purges of baukit-auth have the same.
/// A batch of 1000 rows scans the table and took 1 s with 5 million finished jobs on PostgreSQL 18.7,
/// so `job_outbox` has no index for it.
const PURGE_LIMIT: Duration = Duration::from_mins(5);

/// The pool of a store and how long its operations wait for their answers.
#[derive(Clone, Debug)]
pub(super) struct Answers {
    pool: PgPool,
    limit: Duration,
    purge_limit: Duration,
}

impl Answers {
    pub(super) const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            limit: ANSWER_LIMIT,
            purge_limit: PURGE_LIMIT,
        }
    }

    pub(super) const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Creates the table of `tracer` when it is still missing.
    pub(super) async fn prepare(&self, tracer: &Tracer) -> Result<(), StoreError> {
        answered(self.limit, tracer.prepare(&self.pool)).await
    }

    /// Runs one short operation in a transaction of its own.
    pub(super) async fn of<T>(
        &self,
        operation: impl AsyncFnOnce(&mut PgConnection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        answered_on(&self.pool, self.limit, operation).await
    }

    /// Like [`Self::of`], with the limit of a purge.
    pub(super) async fn of_purge<T>(
        &self,
        operation: impl AsyncFnOnce(&mut PgConnection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        answered_on(&self.pool, self.purge_limit, operation).await
    }
}

#[cfg(test)]
impl super::PostgresJobStore {
    pub(crate) const fn with_answer_limit(mut self, limit: Duration) -> Self {
        self.answers.limit = limit;
        self
    }

    const fn with_purge_limit(mut self, limit: Duration) -> Self {
        self.answers.purge_limit = limit;
        self
    }
}

#[cfg(test)]
#[path = "answers/tests.rs"]
mod tests;
