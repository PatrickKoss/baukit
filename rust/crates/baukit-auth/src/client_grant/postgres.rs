use std::collections::BTreeSet;

use baukit_audit::{
    AuditAction, ChangedClientGrant, GrantChange, NoAuditEvents, TransactionalAuditEvents,
};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use sqlx::{
    PgConnection, PgExecutor, PgPool, Postgres, Row as _, Transaction, postgres::PgRow, types::Json,
};
use uuid::Uuid;

use super::{
    ClientGrant, ClientGrantChange, ClientGrantChangeError, ClientGrantStore,
    ClientGrantStoreError, LimitChange, MAX_LISTED_CLIENT_GRANTS, NewClientGrant, ReplacementGrant,
};
use crate::{
    ApiTokenAuditAccount, OwnerIdIsSubject,
    access::ChosenObjects,
    api_token::permission_codes,
    credential_usage::{limit_from_sql, limit_to_sql},
    store_audit::StoreAudit,
};

macro_rules! grant_columns {
    () => {
        "id, owner_id, issuer, client_id, label, permissions, ask_first, write_limit_per_day, spend_limit_per_day, resources,
         created_at, expires_at, last_used_at, revoked_at"
    };
}

/// A stored change that has no entry yet.
struct ChangedGrant<'a> {
    id: Uuid,
    change: GrantChange,
    permissions: &'a BTreeSet<String>,
    ask_first: &'a BTreeSet<String>,
    at: Timestamp,
}

/// PostgreSQL [`ClientGrantStore`] over the table in
/// [`POSTGRES_CLIENT_GRANTS_MIGRATION_SQL`](super::POSTGRES_CLIENT_GRANTS_MIGRATION_SQL).
///
/// It keeps no grant in memory. `touch_last_used` skips a row that another transaction holds, so a
/// request never waits for the write of another request of the same client. A row whose
/// chosen objects are not of the form of [`ChosenObjects`] fails to load, so the client is refused.
///
/// `A` records a `client_grant_changed` audit entry in the transaction of each stored change, naming
/// the account `K` resolves; see [`Self::with_audit_events`].
#[derive(Clone, Debug)]
pub struct PostgresClientGrantStore<A = NoAuditEvents, K = OwnerIdIsSubject> {
    pool: PgPool,
    audit: StoreAudit<A, K>,
}

impl PostgresClientGrantStore {
    /// Creates a store on `pool`.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            audit: StoreAudit::NONE,
        }
    }
}

impl<A, K> PostgresClientGrantStore<A, K> {
    /// Records each created, changed, revoked and reconnected grant through `audit`. A failed audit
    /// write rolls the change back.
    #[must_use]
    pub fn with_audit_events<B>(self, audit: B) -> PostgresClientGrantStore<B, K> {
        PostgresClientGrantStore {
            pool: self.pool,
            audit: self.audit.with_events(audit),
        }
    }

    /// Names the entries by the subject `account` resolves. Set it when owner ids are internal user
    /// ids, so that an erasure unlinks the entries.
    #[must_use]
    pub fn with_audit_account<J>(self, account: J) -> PostgresClientGrantStore<A, J> {
        PostgresClientGrantStore {
            pool: self.pool,
            audit: self.audit.with_account(account),
        }
    }
}

impl<A: TransactionalAuditEvents, K: ApiTokenAuditAccount> PostgresClientGrantStore<A, K> {
    async fn account_of(&self, owner_id: Uuid) -> Result<String, ClientGrantStoreError> {
        self.audit
            .account_of(owner_id)
            .await
            .map_err(ClientGrantStoreError::new)
    }

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, ClientGrantStoreError> {
        self.audit
            .begin(&self.pool)
            .await
            .map_err(ClientGrantStoreError::new)
    }

    async fn commit_recorded(
        &self,
        transaction: Transaction<'_, Postgres>,
        account: &str,
        changed: ChangedGrant<'_>,
    ) -> Result<(), ClientGrantStoreError> {
        let permissions =
            permission_codes(changed.permissions).map_err(ClientGrantStoreError::new)?;
        let ask_first = permission_codes(changed.ask_first).map_err(ClientGrantStoreError::new)?;
        let action = AuditAction::ClientGrantChanged(ChangedClientGrant {
            account,
            grant_id: changed.id,
            change: changed.change,
            permissions: &permissions,
            ask_first: &ask_first,
        });
        self.audit
            .commit_recorded(transaction, action, changed.at)
            .await
            .map_err(ClientGrantStoreError::new)
    }

    async fn current(&self, client: &NewClientGrant) -> Result<Option<ClientGrant>, sqlx::Error> {
        let row = sqlx::query(concat!(
            "SELECT ",
            grant_columns!(),
            " FROM client_grants
             WHERE owner_id = $1 AND issuer = $2 AND client_id = $3 AND replaced_at IS NULL"
        ))
        .bind(client.owner_id)
        .bind(&client.issuer)
        .bind(&client.client_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(client_grant).transpose()
    }

    async fn insert(
        &self,
        first: &NewClientGrant,
    ) -> Result<Option<ClientGrant>, ClientGrantStoreError> {
        let account = self.account_of(first.owner_id).await?;
        let mut transaction = self.begin().await?;
        let inserted = insert_first(&mut transaction, first)
            .await
            .map_err(ClientGrantStoreError::new)?;
        let Some(grant) = inserted else {
            return Ok(None);
        };
        let created = ChangedGrant {
            id: grant.id,
            change: GrantChange::Created,
            permissions: &grant.permissions,
            ask_first: &grant.ask_first,
            at: first.created_at,
        };
        self.commit_recorded(transaction, &account, created).await?;
        Ok(Some(grant))
    }

    async fn current_or_insert(
        &self,
        first: &NewClientGrant,
    ) -> Result<ClientGrant, ClientGrantStoreError> {
        let current = || async {
            self.current(first)
                .await
                .map_err(ClientGrantStoreError::new)
        };
        if let Some(grant) = current().await? {
            return Ok(grant);
        }
        if let Some(grant) = self.insert(first).await? {
            return Ok(grant);
        }
        current()
            .await?
            .ok_or_else(|| ClientGrantStoreError::new(sqlx::Error::RowNotFound))
    }
}

impl<A, K> ClientGrantStore for PostgresClientGrantStore<A, K>
where
    A: TransactionalAuditEvents + 'static,
    K: ApiTokenAuditAccount + 'static,
{
    async fn find_or_create(
        &self,
        first: NewClientGrant,
    ) -> Result<ClientGrant, ClientGrantStoreError> {
        self.current_or_insert(&first).await
    }

    async fn touch_last_used(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        used_at: Timestamp,
    ) -> Result<(), ClientGrantStoreError> {
        sqlx::query(
            "WITH free AS MATERIALIZED (
                 SELECT id FROM client_grants
                 WHERE owner_id = $1 AND id = $2 AND (last_used_at IS NULL OR last_used_at < $3)
                 FOR NO KEY UPDATE SKIP LOCKED
             )
             UPDATE client_grants SET last_used_at = $3 WHERE id IN (SELECT id FROM free)",
        )
        .bind(owner_id)
        .bind(grant_id)
        .bind(used_at.to_sqlx())
        .execute(&self.pool)
        .await
        .map_err(ClientGrantStoreError::new)?;
        Ok(())
    }

    async fn change(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        change: ClientGrantChange,
        now: Timestamp,
    ) -> Result<Option<ClientGrant>, ClientGrantChangeError> {
        let account = self.account_of(owner_id).await?;
        let mut transaction = self.begin().await?;
        let stored = lock_resources(&mut transaction, owner_id, grant_id, now)
            .await
            .map_err(ClientGrantStoreError::new)?;
        let Some(stored) = stored else {
            return Ok(None);
        };
        let resources = change.resources.applied_to(&stored)?;
        let row = sqlx::query(concat!(
            "UPDATE client_grants SET label = $3, permissions = $4, expires_at = $5,
                 write_limit_per_day = CASE WHEN $7 THEN write_limit_per_day ELSE $8 END,
                 spend_limit_per_day = CASE WHEN $9 THEN spend_limit_per_day ELSE $10 END,
                 ask_first = COALESCE($11::text[], ARRAY(
                     SELECT wanted FROM unnest($4::text[]) AS wanted
                     WHERE CASE WHEN wanted = ANY(permissions) THEN wanted = ANY(ask_first)
                                ELSE wanted = ANY($12::text[]) END)),
                 resources = $13
             WHERE owner_id = $1 AND id = $2 AND replaced_at IS NULL
               AND revoked_at IS NULL AND expires_at > $6
             RETURNING ",
            grant_columns!()
        ))
        .bind(owner_id)
        .bind(grant_id)
        .bind(change.label)
        .bind(change.permissions.iter().collect::<Vec<_>>())
        .bind(change.expires_at.to_sqlx())
        .bind(now.to_sqlx())
        .bind(change.write_limit_per_day == LimitChange::Keep)
        .bind(
            change
                .write_limit_per_day
                .applied_to(None)
                .map(limit_to_sql),
        )
        .bind(change.spend_limit_per_day == LimitChange::Keep)
        .bind(
            change
                .spend_limit_per_day
                .applied_to(None)
                .map(limit_to_sql),
        )
        .bind(
            change
                .ask_first
                .chosen()
                .map(|chosen| chosen.iter().collect::<Vec<_>>()),
        )
        .bind(change.ask_first.added().iter().collect::<Vec<_>>())
        .bind(Json(resources))
        .fetch_optional(&mut *transaction)
        .await
        .map_err(ClientGrantStoreError::new)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let grant = client_grant(&row).map_err(ClientGrantStoreError::new)?;
        let changed = ChangedGrant {
            id: grant.id,
            change: GrantChange::Changed,
            permissions: &grant.permissions,
            ask_first: &grant.ask_first,
            at: now,
        };
        self.commit_recorded(transaction, &account, changed).await?;
        Ok(Some(grant))
    }

    async fn revoke(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        revoked_at: Timestamp,
    ) -> Result<bool, ClientGrantStoreError> {
        let account = self.account_of(owner_id).await?;
        let mut transaction = self.begin().await?;
        let revoked = sqlx::query(
            "UPDATE client_grants SET revoked_at = $3
             WHERE owner_id = $1 AND id = $2 AND replaced_at IS NULL AND revoked_at IS NULL",
        )
        .bind(owner_id)
        .bind(grant_id)
        .bind(revoked_at.to_sqlx())
        .execute(&mut *transaction)
        .await
        .map_err(ClientGrantStoreError::new)?
        .rows_affected();
        if revoked == 0 {
            return Ok(false);
        }
        let changed = ChangedGrant {
            id: grant_id,
            change: GrantChange::Revoked,
            permissions: &BTreeSet::new(),
            ask_first: &BTreeSet::new(),
            at: revoked_at,
        };
        self.commit_recorded(transaction, &account, changed).await?;
        Ok(true)
    }

    async fn reconnect(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        replacement: ReplacementGrant,
    ) -> Result<Option<ClientGrant>, ClientGrantStoreError> {
        let account = self.account_of(owner_id).await?;
        let mut transaction = self.begin().await?;
        let row = sqlx::query(concat!(
            "WITH replaced AS (
                 UPDATE client_grants SET replaced_at = $5
                 WHERE owner_id = $1 AND id = $2 AND replaced_at IS NULL
                   AND (revoked_at IS NOT NULL OR expires_at <= $5)
                 RETURNING owner_id, issuer, client_id, label, write_limit_per_day,
                           spend_limit_per_day
             )
             INSERT INTO client_grants
                 (id, owner_id, issuer, client_id, label, permissions, created_at, expires_at,
                  write_limit_per_day, spend_limit_per_day)
             SELECT $3, owner_id, issuer, client_id, label, $4, $5, $6, write_limit_per_day,
                    spend_limit_per_day
             FROM replaced
             RETURNING ",
            grant_columns!()
        ))
        .bind(owner_id)
        .bind(grant_id)
        .bind(replacement.id)
        .bind(replacement.permissions.iter().collect::<Vec<_>>())
        .bind(replacement.created_at.to_sqlx())
        .bind(replacement.expires_at.to_sqlx())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(ClientGrantStoreError::new)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let grant = client_grant(&row).map_err(ClientGrantStoreError::new)?;
        let changed = ChangedGrant {
            id: grant.id,
            change: GrantChange::Reconnected,
            permissions: &grant.permissions,
            ask_first: &grant.ask_first,
            at: replacement.created_at,
        };
        self.commit_recorded(transaction, &account, changed).await?;
        Ok(Some(grant))
    }

    async fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ClientGrant>, ClientGrantStoreError> {
        let limit = i64::try_from(MAX_LISTED_CLIENT_GRANTS).map_err(ClientGrantStoreError::new)?;
        let rows = sqlx::query(concat!(
            "SELECT ",
            grant_columns!(),
            " FROM client_grants WHERE owner_id = $1 AND replaced_at IS NULL
             ORDER BY (revoked_at IS NULL AND expires_at > $2) DESC, created_at DESC, id DESC
             LIMIT $3"
        ))
        .bind(owner_id)
        .bind(now.to_sqlx())
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(ClientGrantStoreError::new)?;
        rows.iter()
            .map(client_grant)
            .collect::<Result<_, _>>()
            .map_err(ClientGrantStoreError::new)
    }
}

/// Deletes every grant of one account, also the replaced ones, and returns how many rows went.
///
/// An owner foreign key with `ON DELETE CASCADE` does the same. Call this inside the product's erasure
/// transaction when the owner row stays.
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
pub async fn erase_owner_client_grants<'e, E>(
    executor: E,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM client_grants WHERE owner_id = $1")
        .bind(owner_id)
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

/// Locks an active grant for a change and returns its chosen objects.
async fn lock_resources(
    connection: &mut PgConnection,
    owner_id: Uuid,
    grant_id: Uuid,
    now: Timestamp,
) -> Result<Option<ChosenObjects>, sqlx::Error> {
    let stored: Option<Json<ChosenObjects>> = sqlx::query_scalar(
        "SELECT resources FROM client_grants
         WHERE owner_id = $1 AND id = $2 AND replaced_at IS NULL
           AND revoked_at IS NULL AND expires_at > $3
         FOR NO KEY UPDATE",
    )
    .bind(owner_id)
    .bind(grant_id)
    .bind(now.to_sqlx())
    .fetch_optional(connection)
    .await?;
    Ok(stored.map(|Json(chosen)| chosen))
}

async fn insert_first(
    connection: &mut PgConnection,
    first: &NewClientGrant,
) -> Result<Option<ClientGrant>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "INSERT INTO client_grants
                 (id, owner_id, issuer, client_id, permissions, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (owner_id, issuer, client_id) WHERE replaced_at IS NULL DO NOTHING
             RETURNING ",
        grant_columns!()
    ))
    .bind(first.id)
    .bind(first.owner_id)
    .bind(&first.issuer)
    .bind(&first.client_id)
    .bind(first.permissions.iter().collect::<Vec<_>>())
    .bind(first.created_at.to_sqlx())
    .bind(first.expires_at.to_sqlx())
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(client_grant).transpose()
}

fn client_grant(row: &PgRow) -> Result<ClientGrant, sqlx::Error> {
    let permissions: Vec<String> = row.try_get("permissions")?;
    let ask_first: Vec<String> = row.try_get("ask_first")?;
    Ok(ClientGrant {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        issuer: row.try_get("issuer")?,
        client_id: row.try_get("client_id")?,
        label: row.try_get("label")?,
        permissions: permissions.into_iter().collect(),
        ask_first: ask_first.into_iter().collect(),
        write_limit_per_day: limit_from_sql(row.try_get("write_limit_per_day")?)?,
        spend_limit_per_day: limit_from_sql(row.try_get("spend_limit_per_day")?)?,
        resources: row.try_get::<Json<ChosenObjects>, _>("resources")?.0,
        created_at: row.try_get::<SqlTimestamp, _>("created_at")?.to_jiff(),
        expires_at: row.try_get::<SqlTimestamp, _>("expires_at")?.to_jiff(),
        last_used_at: row
            .try_get::<Option<SqlTimestamp>, _>("last_used_at")?
            .map(SqlTimestamp::to_jiff),
        revoked_at: row
            .try_get::<Option<SqlTimestamp>, _>("revoked_at")?
            .map(SqlTimestamp::to_jiff),
    })
}
