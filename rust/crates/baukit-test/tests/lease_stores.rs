//! Three shapes of lease tables on PostgreSQL, for the conformance and the trace test.

use std::sync::atomic::{AtomicI64, Ordering};

use baukit_test::protocol::{LeaseStore, LeaseWrite};
use sqlx::PgPool;
use uuid::Uuid;

pub async fn create_tables(pool: &PgPool) -> Result<(), sqlx::Error> {
    for statement in [
        "CREATE TABLE report_exports (\
             id uuid PRIMARY KEY, claim_token uuid, locked_until timestamptz, finished_at timestamptz)",
        "CREATE TABLE outgoing_messages (\
             id uuid PRIMARY KEY, attempts integer NOT NULL DEFAULT 0, next_attempt_at bigint NOT NULL)",
        "CREATE TABLE sweep_leases (\
             name text PRIMARY KEY, holder text NOT NULL, generation bigint NOT NULL, \
             locked_until timestamptz NOT NULL)",
    ] {
        sqlx::query(statement).execute(pool).await?;
    }
    Ok(())
}

/// The two writes of [`TokenStore`] that a test may replace with a flawed statement.
#[derive(Clone, Copy)]
pub struct TokenWrites {
    pub extend: &'static str,
    pub release: &'static str,
}

impl TokenWrites {
    pub const CHECKED: Self = Self {
        extend: "UPDATE report_exports SET locked_until = now() + interval '5 minutes' \
                 WHERE id = $1 AND claim_token = $2 AND locked_until > now()",
        release: "UPDATE report_exports SET claim_token = NULL, locked_until = NULL \
                  WHERE id = $1 AND claim_token = $2",
    };
}

/// One row per job. A claim writes a random token and a deadline.
pub struct TokenStore {
    pub pool: PgPool,
    pub id: Uuid,
    writes: TokenWrites,
}

impl TokenStore {
    pub fn new(pool: PgPool, writes: TokenWrites) -> Self {
        Self {
            pool,
            id: Uuid::new_v4(),
            writes,
        }
    }

    async fn write(&self, sql: &'static str, token: Uuid) -> Result<LeaseWrite, sqlx::Error> {
        let done = sqlx::query(sql)
            .bind(self.id)
            .bind(token)
            .execute(&self.pool)
            .await?;
        Ok(LeaseWrite::from_rows(done.rows_affected()))
    }
}

impl LeaseStore for TokenStore {
    type Lease = Uuid;
    type Error = sqlx::Error;

    async fn reset(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO report_exports (id) VALUES ($1) ON CONFLICT (id) DO UPDATE \
             SET claim_token = NULL, locked_until = NULL, finished_at = NULL",
        )
        .bind(self.id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn claim(&self) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "UPDATE report_exports SET claim_token = $2, locked_until = now() + interval '5 minutes' \
             WHERE id = $1 AND finished_at IS NULL \
               AND (locked_until IS NULL OR locked_until <= now()) \
             RETURNING claim_token",
        )
        .bind(self.id)
        .bind(Uuid::new_v4())
        .fetch_optional(&self.pool)
        .await
    }

    async fn extend(&self, token: &Uuid) -> Result<LeaseWrite, sqlx::Error> {
        self.write(self.writes.extend, *token).await
    }

    async fn release(&self, token: &Uuid) -> Result<LeaseWrite, sqlx::Error> {
        self.write(self.writes.release, *token).await
    }

    async fn finish(&self, token: &Uuid) -> Result<LeaseWrite, sqlx::Error> {
        self.write(
            "UPDATE report_exports SET claim_token = NULL, locked_until = NULL, finished_at = now() \
             WHERE id = $1 AND claim_token = $2",
            *token,
        )
        .await
    }

    async fn expire(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE report_exports SET locked_until = now() - interval '1 second' \
             WHERE id = $1 AND locked_until IS NOT NULL",
        )
        .bind(self.id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

const RETRY_AFTER_SECONDS: i64 = 300;

/// A batch claim counts the attempt and moves the due time. A finish deletes the row, nothing
/// extends a lease, and the caller passes the time.
pub struct AttemptStore {
    pub pool: PgPool,
    pub id: Uuid,
    pub now: AtomicI64,
}

impl AttemptStore {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            id: Uuid::new_v4(),
            now: AtomicI64::new(1),
        }
    }

    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

impl LeaseStore for AttemptStore {
    type Lease = i32;
    type Error = sqlx::Error;

    async fn reset(&self) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM outgoing_messages")
            .execute(&self.pool)
            .await?;
        sqlx::query("INSERT INTO outgoing_messages (id, next_attempt_at) VALUES ($1, $2)")
            .bind(self.id)
            .bind(self.now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn claim(&self) -> Result<Option<i32>, sqlx::Error> {
        let claimed: Vec<i32> = sqlx::query_scalar(
            "WITH due AS (\
                 SELECT id FROM outgoing_messages WHERE next_attempt_at <= $1 \
                 ORDER BY next_attempt_at LIMIT 10 FOR UPDATE SKIP LOCKED) \
             UPDATE outgoing_messages AS message \
             SET attempts = message.attempts + 1, next_attempt_at = $2 \
             FROM due WHERE message.id = due.id RETURNING message.attempts",
        )
        .bind(self.now())
        .bind(self.now() + RETRY_AFTER_SECONDS)
        .fetch_all(&self.pool)
        .await?;
        Ok(claimed.first().copied())
    }

    async fn extend(&self, _attempt: &i32) -> Result<LeaseWrite, sqlx::Error> {
        Ok(LeaseWrite::NotOffered)
    }

    async fn release(&self, attempt: &i32) -> Result<LeaseWrite, sqlx::Error> {
        let done = sqlx::query(
            "UPDATE outgoing_messages SET next_attempt_at = $3 WHERE id = $1 AND attempts = $2",
        )
        .bind(self.id)
        .bind(attempt)
        .bind(self.now())
        .execute(&self.pool)
        .await?;
        Ok(LeaseWrite::from_rows(done.rows_affected()))
    }

    async fn finish(&self, attempt: &i32) -> Result<LeaseWrite, sqlx::Error> {
        let done = sqlx::query("DELETE FROM outgoing_messages WHERE id = $1 AND attempts = $2")
            .bind(self.id)
            .bind(attempt)
            .execute(&self.pool)
            .await?;
        Ok(LeaseWrite::from_rows(done.rows_affected()))
    }

    async fn expire(&self) -> Result<(), sqlx::Error> {
        self.now.fetch_add(RETRY_AFTER_SECONDS, Ordering::SeqCst);
        Ok(())
    }
}

/// One row for the whole process, inserted by the first claim. Every claim uses one holder name, and
/// the work never ends, so there is no finish.
pub struct SingleRowStore {
    pub pool: PgPool,
}

impl SingleRowStore {
    pub const NAME: &str = "nightly_sweep";
    const HOLDER: &str = "worker-1";

    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn write(&self, sql: &'static str, generation: i64) -> Result<LeaseWrite, sqlx::Error> {
        let done = sqlx::query(sql)
            .bind(Self::NAME)
            .bind(Self::HOLDER)
            .bind(generation)
            .execute(&self.pool)
            .await?;
        Ok(LeaseWrite::from_rows(done.rows_affected()))
    }
}

impl LeaseStore for SingleRowStore {
    type Lease = i64;
    type Error = sqlx::Error;

    async fn reset(&self) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM sweep_leases")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn claim(&self) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO sweep_leases AS lease (name, holder, generation, locked_until) \
             VALUES ($1, $2, 1, now() + interval '5 minutes') \
             ON CONFLICT (name) DO UPDATE SET holder = EXCLUDED.holder, \
                 generation = lease.generation + 1, locked_until = EXCLUDED.locked_until \
             WHERE lease.locked_until <= now() RETURNING generation",
        )
        .bind(Self::NAME)
        .bind(Self::HOLDER)
        .fetch_optional(&self.pool)
        .await
    }

    async fn extend(&self, generation: &i64) -> Result<LeaseWrite, sqlx::Error> {
        self.write(
            "UPDATE sweep_leases SET locked_until = now() + interval '5 minutes' \
             WHERE name = $1 AND holder = $2 AND generation = $3 AND locked_until > now()",
            *generation,
        )
        .await
    }

    async fn release(&self, generation: &i64) -> Result<LeaseWrite, sqlx::Error> {
        self.write(
            "UPDATE sweep_leases SET locked_until = now() \
             WHERE name = $1 AND holder = $2 AND generation = $3 AND locked_until > now()",
            *generation,
        )
        .await
    }

    async fn finish(&self, _generation: &i64) -> Result<LeaseWrite, sqlx::Error> {
        Ok(LeaseWrite::NotOffered)
    }

    async fn expire(&self) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE sweep_leases SET locked_until = now() - interval '1 second'")
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
