use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use std::{collections::BTreeSet, io, num::NonZeroU32, time::Duration};

use baukit_audit::{AuditAction, NoAuditEvents, TransactionalAuditEvents};
use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use jiff::{SignedDuration, Timestamp};
use sqlx::{
    PgConnection, PgExecutor, PgPool, Postgres, Row as _, Transaction, pool::PoolConnection,
    postgres::PgRow, types::Json,
};
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    ApiToken, ApiTokenAuditAccount, ApiTokenPolicyRejection, ApiTokenRecord, ApiTokenStore,
    ApiTokenStoreError, MAX_LISTED_API_TOKENS, OwnerIdIsSubject, PreparedApiToken, StoredApiToken,
    access::ChosenObjects,
    api_token::permission_codes,
    credential_usage::{limit_from_sql, limit_to_sql},
    store_audit::StoreAudit,
};

macro_rules! token_columns {
    () => {
        "id, owner_id, name, token_prefix, grants, ask_first, write_limit_per_day, spend_limit_per_day, resources, created_at, expires_at, last_used_at, revoked_at"
    };
}

/// How long a revoked or expired token stays listed before [`purges`] deletes it.
const INACTIVE_TOKEN_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

/// How long the maintenance job waits for one batch. The network may have dropped the connection.
pub(crate) const PURGE_LIMIT: Duration = Duration::from_mins(5);

const OWNER_LOCK_NAMESPACE: &str = "baukit_auth.api_tokens:";

/// PostgreSQL [`ApiTokenStore`] over the table in
/// [`POSTGRES_API_TOKENS_MIGRATION_SQL`](crate::POSTGRES_API_TOKENS_MIGRATION_SQL).
///
/// Grants are written in the same `INSERT` as the digest, so a token and its
/// grants commit together or not at all. `touch_last_used` only moves
/// `last_used_at` forward. It skips a row that another transaction holds, so a
/// request never waits for the write of another request with the same token. Of
/// several requests at the same moment, the stored use can be an earlier one.
///
/// `A` records each created and revoked token in the transaction of the change, naming the account `K`
/// resolves; see [`Self::with_audit_events`].
///
/// A row whose chosen objects are not of the form of
/// [`ChosenObjects`] fails to load, so the token is refused.
#[derive(Clone, Debug)]
pub struct PostgresApiTokenStore<A = NoAuditEvents, K = OwnerIdIsSubject> {
    pool: PgPool,
    audit: StoreAudit<A, K>,
    active_limit: Option<ActiveTokenLimit>,
}

#[derive(Clone, Debug)]
struct ActiveTokenLimit {
    maximum: NonZeroU32,
    rejection: ApiTokenPolicyRejection,
}

impl PostgresApiTokenStore {
    /// Creates a store without a per-owner token limit.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            audit: StoreAudit::NONE,
            active_limit: None,
        }
    }
}

impl<A, K> PostgresApiTokenStore<A, K> {
    /// Records each created and revoked token through `audit`. A failed audit write rolls the change
    /// back. Give the audit events to the store or to
    /// [`ApiTokenService::with_audit_events`](crate::ApiTokenService::with_audit_events), not to both,
    /// or each change gets two entries.
    #[must_use]
    pub fn with_audit_events<B>(self, audit: B) -> PostgresApiTokenStore<B, K> {
        PostgresApiTokenStore {
            pool: self.pool,
            audit: self.audit.with_events(audit),
            active_limit: self.active_limit,
        }
    }

    /// Names the entries by the subject `account` resolves. Set it when owner ids are internal user
    /// ids, so that an erasure unlinks the entries.
    #[must_use]
    pub fn with_audit_account<J>(self, account: J) -> PostgresApiTokenStore<A, J> {
        PostgresApiTokenStore {
            pool: self.pool,
            audit: self.audit.with_account(account),
            active_limit: self.active_limit,
        }
    }

    /// Rejects issuing when the owner already has `maximum` active tokens.
    ///
    /// Active means unrevoked and unexpired at the new token's `created_at`.
    /// The count and the insert run in one transaction under a per-owner
    /// advisory lock, so concurrent issues cannot overshoot the limit. Over
    /// the limit, `create` returns `rejection` as
    /// [`ApiTokenStoreError::PolicyRejected`] and writes nothing.
    #[must_use]
    pub fn with_active_token_limit(
        mut self,
        maximum: NonZeroU32,
        rejection: ApiTokenPolicyRejection,
    ) -> Self {
        self.active_limit = Some(ActiveTokenLimit { maximum, rejection });
        self
    }
}

impl<A: TransactionalAuditEvents, K: ApiTokenAuditAccount> PostgresApiTokenStore<A, K> {
    async fn create_token(
        &self,
        prepared: PreparedApiToken,
    ) -> Result<ApiToken, ApiTokenStoreError> {
        let record = prepared.record();
        let account = self.audit.account_of(record.owner_id).await?;
        let mut transaction = self.begin().await?;
        if let Some(limit) = &self.active_limit {
            let active =
                lock_and_count_active(&mut transaction, record.owner_id, record.created_at)
                    .await
                    .map_err(ApiTokenStoreError::internal)?;
            if active >= i64::from(limit.maximum.get()) {
                return Err(ApiTokenStoreError::PolicyRejected(limit.rejection.clone()));
            }
        }
        let token = insert_api_token(&mut *transaction, &prepared)
            .await
            .map_err(ApiTokenStoreError::internal)?;
        let permissions = permission_codes(&token.grants).map_err(ApiTokenStoreError::internal)?;
        let ask_first = permission_codes(&token.ask_first).map_err(ApiTokenStoreError::internal)?;
        let created = AuditAction::ApiTokenCreated {
            account: &account,
            token_id: token.id,
            permissions: &permissions,
            ask_first: &ask_first,
        };
        self.audit
            .commit_recorded(transaction, created, token.created_at)
            .await
            .map_err(ApiTokenStoreError::internal)?;
        Ok(token)
    }

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, ApiTokenStoreError> {
        self.audit
            .begin(&self.pool)
            .await
            .map_err(ApiTokenStoreError::internal)
    }

    async fn find_token(
        &self,
        secret_hash: &[u8],
    ) -> Result<Option<StoredApiToken>, ApiTokenStoreError> {
        let row = sqlx::query(concat!(
            "SELECT ",
            token_columns!(),
            ", token_hash FROM api_tokens WHERE token_hash = $1"
        ))
        .bind(secret_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(ApiTokenStoreError::internal)?;
        row.map(|row| stored_token(&row))
            .transpose()
            .map_err(ApiTokenStoreError::internal)
    }

    async fn touch(&self, token_id: Uuid, used_at: Timestamp) -> Result<(), ApiTokenStoreError> {
        sqlx::query(
            "WITH free AS MATERIALIZED (
                 SELECT id FROM api_tokens
                 WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < $2)
                 FOR NO KEY UPDATE SKIP LOCKED
             )
             UPDATE api_tokens SET last_used_at = $2 WHERE id IN (SELECT id FROM free)",
        )
        .bind(token_id)
        .bind(used_at.to_sqlx())
        .execute(&self.pool)
        .await
        .map_err(ApiTokenStoreError::internal)?;
        Ok(())
    }

    async fn revoke_token(
        &self,
        owner_id: Uuid,
        token_id: Uuid,
        revoked_at: Timestamp,
    ) -> Result<bool, ApiTokenStoreError> {
        let account = self.audit.account_of(owner_id).await?;
        let mut transaction = self.begin().await?;
        let revoked = sqlx::query(
            "UPDATE api_tokens SET revoked_at = $3
             WHERE owner_id = $1 AND id = $2 AND revoked_at IS NULL",
        )
        .bind(owner_id)
        .bind(token_id)
        .bind(revoked_at.to_sqlx())
        .execute(&mut *transaction)
        .await
        .map_err(ApiTokenStoreError::internal)?
        .rows_affected();
        if revoked == 0 {
            return Ok(false);
        }
        let revoked = AuditAction::ApiTokenRevoked {
            account: &account,
            token_id,
        };
        self.audit
            .commit_recorded(transaction, revoked, revoked_at)
            .await
            .map_err(ApiTokenStoreError::internal)?;
        Ok(true)
    }

    async fn list_tokens(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ApiToken>, ApiTokenStoreError> {
        let limit = i64::try_from(MAX_LISTED_API_TOKENS).map_err(ApiTokenStoreError::internal)?;
        let rows = sqlx::query(concat!(
            "SELECT ",
            token_columns!(),
            " FROM api_tokens WHERE owner_id = $1
             ORDER BY (revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2)) DESC,
                      created_at DESC, id DESC
             LIMIT $3"
        ))
        .bind(owner_id)
        .bind(now.to_sqlx())
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(ApiTokenStoreError::internal)?;
        rows.iter()
            .map(api_token)
            .collect::<Result<_, _>>()
            .map_err(ApiTokenStoreError::internal)
    }
}

impl<A, K> ApiTokenStore for PostgresApiTokenStore<A, K>
where
    A: TransactionalAuditEvents + 'static,
    K: ApiTokenAuditAccount + 'static,
{
    async fn create(&self, record: ApiTokenRecord) -> Result<ApiToken, ApiTokenStoreError> {
        let prepared =
            PreparedApiToken::from_record(record).map_err(ApiTokenStoreError::internal)?;
        self.create_token(prepared).await
    }

    fn find_by_hash(
        &self,
        secret_hash: &[u8],
    ) -> impl Future<Output = Result<Option<StoredApiToken>, ApiTokenStoreError>> + Send {
        self.find_token(secret_hash)
    }

    fn touch_last_used(
        &self,
        token_id: Uuid,
        used_at: Timestamp,
    ) -> impl Future<Output = Result<(), ApiTokenStoreError>> + Send {
        self.touch(token_id, used_at)
    }

    fn revoke(
        &self,
        owner_id: Uuid,
        token_id: Uuid,
        revoked_at: Timestamp,
    ) -> impl Future<Output = Result<bool, ApiTokenStoreError>> + Send {
        self.revoke_token(owner_id, token_id, revoked_at)
    }

    fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<Vec<ApiToken>, ApiTokenStoreError>> + Send {
        self.list_tokens(owner_id, now)
    }
}

/// Deletes every token belonging to one owner and returns how many rows went.
///
/// Products whose owner foreign key uses `ON DELETE CASCADE` get this for free.
/// Call it inside the product's erasure transaction when the owner row is kept
/// or no foreign key exists.
///
/// Lock in the order of a write that calls [`Caller::recheck`](crate::access::Caller::recheck), or the
/// two can deadlock: first the product's own rows, then the grants and tokens, then the owner row, and the
/// audit entries last. Do not lock an owner row first that these rows reference: a new grant holds its
/// row and then waits for the owner. A cascade from the owner row does not keep that order, so delete
/// the product's rows before the owner.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_api_tokens<'e, E>(executor: E, owner_id: Uuid) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM api_tokens WHERE owner_id = $1")
        .bind(owner_id)
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

/// Deletes one batch of tokens revoked or expired before `cutoff`.
///
/// Returns the number of deleted rows. Call it again until it returns less
/// than `limit`. Rows locked by a concurrent writer are skipped, not waited on.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_inactive_api_tokens<'e, E>(
    executor: E,
    cutoff: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT id FROM api_tokens
             WHERE revoked_at < $1 OR expires_at < $1
             ORDER BY id
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         DELETE FROM api_tokens WHERE id IN (SELECT id FROM batch)",
    )
    .bind(cutoff.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected();
    Ok(deleted)
}

/// The purges of every table this crate ships, for the maintenance run.
///
/// It deletes `api_tokens` rows revoked or expired for 30 days, `credential_usage` and `spend_holds` rows of days more
/// than 30 days ago, `pending_actions` rows decided for 30 days and, with the `browser-session` feature, session families that ended a day ago or earlier. It also cancels the pending actions whose expiry has passed. To keep tokens longer, drop their
/// purge with [`Purges::without`] and add one that calls [`purge_inactive_api_tokens`] with
/// another cutoff.
#[must_use]
pub fn purges(pool: &PgPool) -> Purges {
    let purges = api_token_purges(pool)
        .with_all(crate::credential_usage::purges(pool))
        .with_all(crate::pending_action::purges(pool));
    #[cfg(feature = "browser-session")]
    let purges = purges.with_all(crate::browser_session::purges(pool));
    purges
}

fn api_token_purges(pool: &PgPool) -> Purges {
    let pool = pool.clone();
    Purges::new().with("api_tokens", move |now| {
        let pool = pool.clone();
        async move {
            let before = cutoff(now, INACTIVE_TOKEN_RETENTION);
            let mut connection = pool.acquire().await?;
            let purge = purge_inactive_api_tokens(&mut *connection, before, PURGE_BATCH);
            let answer = timeout(PURGE_LIMIT, purge).await.ok();
            purged(connection, answer).map(|deleted| PurgeBatch::of(deleted, PURGE_BATCH))
        }
    })
}

/// The `answer` to a batch of a purge. Without one the `connection` closes.
pub(crate) fn purged<T>(
    mut connection: PoolConnection<Postgres>,
    answer: Option<Result<T, sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    answer.unwrap_or_else(|| {
        connection.close_on_drop();
        Err(io::Error::from(io::ErrorKind::TimedOut).into())
    })
}

async fn lock_and_count_active(
    connection: &mut PgConnection,
    owner_id: Uuid,
    at: Timestamp,
) -> Result<i64, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1 || $2::text, 0))")
        .bind(OWNER_LOCK_NAMESPACE)
        .bind(owner_id)
        .execute(&mut *connection)
        .await?;
    sqlx::query_scalar(
        "SELECT count(*) FROM api_tokens
         WHERE owner_id = $1
           AND revoked_at IS NULL
           AND (expires_at IS NULL OR expires_at > $2)",
    )
    .bind(owner_id)
    .bind(at.to_sqlx())
    .fetch_one(connection)
    .await
}

/// Inserts a prepared token through a pool or caller-owned transaction.
///
/// Pass a token from [`ApiTokenService::prepare`](crate::ApiTokenService::prepare)
/// and `&mut *transaction` to commit the token with the caller's other writes.
/// This function does not take a lock or enforce the store's active token limit.
/// The caller must check its policy in the same transaction before inserting.
///
/// A request that ends after the erasure of its owner can still insert a token.
/// Add the owner foreign key from the migration header, or pass the connection
/// of a `baukit_erasure::begin_fenced_write` transaction.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn insert_api_token<'e, E>(
    executor: E,
    prepared: &PreparedApiToken,
) -> Result<ApiToken, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let record = prepared.record();
    let row = sqlx::query(concat!(
        "INSERT INTO api_tokens
             (id, owner_id, name, token_hash, token_prefix, grants, created_at, expires_at,
              write_limit_per_day, spend_limit_per_day, ask_first, resources)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         RETURNING ",
        token_columns!()
    ))
    .bind(record.id)
    .bind(record.owner_id)
    .bind(&record.name)
    .bind(&record.secret_hash)
    .bind(&record.display_prefix)
    .bind(record.grants.iter().map(String::as_str).collect::<Vec<_>>())
    .bind(record.created_at.to_sqlx())
    .bind(record.expires_at.to_sqlx())
    .bind(record.write_limit_per_day.map(limit_to_sql))
    .bind(record.spend_limit_per_day.map(limit_to_sql))
    .bind(record.ask_first.iter().collect::<Vec<_>>())
    .bind(Json(&record.resources))
    .fetch_one(executor)
    .await?;
    api_token(&row)
}

fn stored_token(row: &PgRow) -> Result<StoredApiToken, sqlx::Error> {
    Ok(StoredApiToken {
        token: api_token(row)?,
        secret_hash: row.try_get("token_hash")?,
    })
}

fn api_token(row: &PgRow) -> Result<ApiToken, sqlx::Error> {
    let grants: Vec<String> = row.try_get("grants")?;
    let ask_first: Vec<String> = row.try_get("ask_first")?;
    Ok(ApiToken {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        name: row.try_get("name")?,
        display_prefix: row.try_get("token_prefix")?,
        grants: grants.into_iter().collect::<BTreeSet<_>>(),
        ask_first: ask_first.into_iter().collect(),
        write_limit_per_day: limit_from_sql(row.try_get("write_limit_per_day")?)?,
        spend_limit_per_day: limit_from_sql(row.try_get("spend_limit_per_day")?)?,
        resources: row.try_get::<Json<ChosenObjects>, _>("resources")?.0,
        created_at: row.try_get::<SqlTimestamp, _>("created_at")?.to_jiff(),
        expires_at: row
            .try_get::<Option<SqlTimestamp>, _>("expires_at")?
            .map(SqlTimestamp::to_jiff),
        last_used_at: row
            .try_get::<Option<SqlTimestamp>, _>("last_used_at")?
            .map(SqlTimestamp::to_jiff),
        revoked_at: row
            .try_get::<Option<SqlTimestamp>, _>("revoked_at")?
            .map(SqlTimestamp::to_jiff),
    })
}
