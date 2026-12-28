//! PostgreSQL [`RenewalStore`]. Apply [`TOKEN_RENEWALS_MIGRATION_SQL`] first.

use std::time::Duration;

use baukit_core::error_text::database_error_without_values;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{
    ClaimOutcome, EarlierRequests, RenewalClaim, RenewalEnd, RenewalRequest, RenewalStore,
    RenewalStoreError, TokensDigest,
};

/// Table `baukit_token_renewals`.
///
/// Add the foreign key to the product's owner table in the product's migration:
///
/// ```sql
/// ALTER TABLE baukit_token_renewals ADD CONSTRAINT baukit_token_renewals_owner
///     FOREIGN KEY (owner_id) REFERENCES <owner table> (id) ON DELETE CASCADE;
/// ```
///
/// Without it, a renewal that starts during an erasure and is killed leaves a row with the id of the
/// erased owner.
pub const TOKEN_RENEWALS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0002_baukit_integrations_token_renewals.sql");

const CLAIM_SQL: &str = "INSERT INTO baukit_token_renewals AS held (owner_id, scope_id, claim_id, claimed_until)
    VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4))
    ON CONFLICT (owner_id, scope_id) DO UPDATE SET claim_id = EXCLUDED.claim_id,
        claimed_until = CASE WHEN held.claim_id = EXCLUDED.claim_id
            THEN GREATEST(held.claimed_until, EXCLUDED.claimed_until) ELSE EXCLUDED.claimed_until END
    WHERE held.claim_id IS NULL OR held.claim_id = EXCLUDED.claim_id
        OR held.claimed_until <= clock_timestamp()
    RETURNING tokens_digest, attempts, refused,
        GREATEST(0, ceil(extract(epoch FROM retry_at - clock_timestamp()) * 1000))::bigint";
const RECORD_SQL: &str = "UPDATE baukit_token_renewals SET tokens_digest = $4, attempts = $5,
        retry_at = clock_timestamp() + make_interval(secs => $6), refused = false,
        claimed_until = clock_timestamp() + make_interval(secs => $7)
    WHERE owner_id = $1 AND scope_id = $2 AND claim_id = $3";
const FORGET_CLAIM_SQL: &str = "DELETE FROM baukit_token_renewals
    WHERE owner_id = $1 AND scope_id = $2 AND claim_id = $3";
const REFUSED_SQL: &str = "UPDATE baukit_token_renewals
    SET claim_id = NULL, claimed_until = NULL, refused = true
    WHERE owner_id = $1 AND scope_id = $2 AND claim_id = $3 AND tokens_digest IS NOT NULL";
const WAIT_SQL: &str = "UPDATE baukit_token_renewals SET claim_id = NULL, claimed_until = NULL,
        retry_at = GREATEST(retry_at, clock_timestamp() + make_interval(secs => $4))
    WHERE owner_id = $1 AND scope_id = $2 AND claim_id = $3 AND tokens_digest IS NOT NULL";
const FORGET_SQL: &str = "DELETE FROM baukit_token_renewals WHERE owner_id = $1 AND scope_id = $2
        AND (claimed_until IS NULL OR claimed_until <= clock_timestamp())";
const FORGET_OWNER_SQL: &str = "DELETE FROM baukit_token_renewals WHERE owner_id = $1";

type EarlierColumns = (Option<Vec<u8>>, i64, bool, Option<i64>);

/// Claims in PostgreSQL. Every statement names the owner.
#[derive(Clone, Debug)]
pub struct PostgresRenewalStore {
    pool: PgPool,
}

impl PostgresRenewalStore {
    /// Store on `pool`.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn end_with(
        &self,
        sql: &'static str,
        claim: &RenewalClaim,
        wait: Option<Duration>,
    ) -> Result<u64, sqlx::Error> {
        let mut query = sqlx::query(sql)
            .bind(claim.owner_id)
            .bind(claim.scope_id)
            .bind(claim.claim_id);
        if let Some(wait) = wait {
            query = query.bind(wait.as_secs_f64());
        }
        let done = query.execute(&self.pool).await?;
        Ok(done.rows_affected())
    }

    async fn end_claim(&self, claim: &RenewalClaim, end: RenewalEnd) -> Result<(), sqlx::Error> {
        let ended = match end {
            RenewalEnd::Forget => 0,
            RenewalEnd::Refused => self.end_with(REFUSED_SQL, claim, None).await?,
            RenewalEnd::Wait(wait) => self.end_with(WAIT_SQL, claim, Some(wait)).await?,
        };
        if ended == 0 {
            self.end_with(FORGET_CLAIM_SQL, claim, None).await?;
        }
        Ok(())
    }
}

/// Deletes the renewals of `owner_id` in the transaction of `connection`, and returns how many there
/// were. Call it in the product's erasure, after the credentials are deleted.
///
/// # Errors
///
/// The database error.
pub async fn erase_owner_renewals(
    connection: &mut PgConnection,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error> {
    sqlx::query(FORGET_OWNER_SQL)
        .bind(owner_id)
        .execute(connection)
        .await
        .map(|done| done.rows_affected())
}

fn store_error(error: &sqlx::Error) -> RenewalStoreError {
    RenewalStoreError(database_error_without_values(error))
}

fn earlier(
    (tokens, attempts, refused, wait): EarlierColumns,
) -> Result<Option<EarlierRequests>, RenewalStoreError> {
    let Some(tokens) = tokens else {
        return Ok(None);
    };
    let tokens = <[u8; 32]>::try_from(tokens.as_slice())
        .map_err(|error| RenewalStoreError(error.to_string()))?;
    Ok(Some(EarlierRequests {
        tokens: TokensDigest(tokens),
        attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
        wait: Duration::from_millis(wait.map_or(0, i64::unsigned_abs)),
        refused,
    }))
}

impl RenewalStore for PostgresRenewalStore {
    async fn claim(
        &self,
        claim: &RenewalClaim,
        lease: Duration,
    ) -> Result<ClaimOutcome, RenewalStoreError> {
        let claimed: Result<Option<EarlierColumns>, _> = sqlx::query_as(CLAIM_SQL)
            .bind(claim.owner_id)
            .bind(claim.scope_id)
            .bind(claim.claim_id)
            .bind(lease.as_secs_f64())
            .fetch_optional(&self.pool)
            .await;
        match claimed {
            Ok(Some(columns)) => Ok(ClaimOutcome::Claimed(earlier(columns)?)),
            Ok(None) => Ok(ClaimOutcome::Busy),
            Err(error)
                if error
                    .as_database_error()
                    .is_some_and(|error| error.is_foreign_key_violation()) =>
            {
                Ok(ClaimOutcome::OwnerGone)
            }
            Err(error) => Err(store_error(&error)),
        }
    }

    async fn record_request(
        &self,
        claim: &RenewalClaim,
        request: &RenewalRequest,
    ) -> Result<bool, RenewalStoreError> {
        sqlx::query(RECORD_SQL)
            .bind(claim.owner_id)
            .bind(claim.scope_id)
            .bind(claim.claim_id)
            .bind(request.tokens.0.as_slice())
            .bind(i64::from(request.attempt))
            .bind(request.pause.as_secs_f64())
            .bind(request.lease.as_secs_f64())
            .execute(&self.pool)
            .await
            .map(|done| done.rows_affected() == 1)
            .map_err(|error| store_error(&error))
    }

    async fn end(&self, claim: &RenewalClaim, end: RenewalEnd) -> Result<(), RenewalStoreError> {
        self.end_claim(claim, end)
            .await
            .map_err(|error| store_error(&error))
    }

    async fn forget(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), RenewalStoreError> {
        sqlx::query(FORGET_SQL)
            .bind(owner_id)
            .bind(scope_id)
            .execute(&self.pool)
            .await
            .map(drop)
            .map_err(|error| store_error(&error))
    }
}

#[cfg(test)]
mod tests {
    use super::store_error;

    #[test]
    fn a_store_error_has_the_sqlstate_and_no_value_of_a_row() {
        let error = store_error(&baukit_test::rejected_value_error("a private note"));
        assert_eq!(error.to_string(), "renewal store failed: SQLSTATE 22P02");
    }
}
