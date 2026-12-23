use std::time::Duration;

use baukit_core::answer_limit::{ANSWER_LIMIT, answered_on};
use sqlx::{PgConnection, PgPool};

use crate::StoreError;

/// The pool of a store and how long one operation waits for its answers.
#[derive(Clone, Debug)]
pub(super) struct Answers {
    pool: PgPool,
    limit: Duration,
}

impl Answers {
    pub(super) const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            limit: ANSWER_LIMIT,
        }
    }

    pub(super) const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Runs one short operation. Its connection closes when an answer is missing.
    pub(super) async fn of<T>(
        &self,
        operation: impl AsyncFnOnce(&mut PgConnection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        answered_on(&self.pool, self.limit, operation).await
    }
}

#[cfg(test)]
impl super::PostgresJobStore {
    pub(crate) const fn with_answer_limit(mut self, limit: Duration) -> Self {
        self.answers.limit = limit;
        self
    }
}

#[cfg(test)]
#[path = "answers/tests.rs"]
mod tests;
