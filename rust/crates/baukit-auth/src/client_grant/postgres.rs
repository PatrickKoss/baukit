use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use sqlx::{PgExecutor, PgPool, Row as _, postgres::PgRow};
use uuid::Uuid;

use super::{
    ClientGrant, ClientGrantChange, ClientGrantStore, ClientGrantStoreError, MAX_LISTED_CLIENT_GRANTS, NewClientGrant,
    ReplacementGrant,
};

macro_rules! grant_columns {
    () => {
        "id, owner_id, issuer, client_id, label, permissions, resources <> '{}'::jsonb AS narrowed,
         created_at, expires_at, last_used_at, revoked_at"
    };
}

/// PostgreSQL [`ClientGrantStore`] over the table in
/// [`POSTGRES_CLIENT_GRANTS_MIGRATION_SQL`](super::POSTGRES_CLIENT_GRANTS_MIGRATION_SQL).
///
/// It keeps no grant in memory. `touch_last_used` skips a row that another transaction holds, so a
/// request never waits for the write of another request of the same client. A row that names chosen
/// objects fails to load, because this release cannot apply them.
#[derive(Clone, Debug)]
pub struct PostgresClientGrantStore {
    pool: PgPool,
}

impl PostgresClientGrantStore {
    /// Creates a store on `pool`.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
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

    async fn insert(&self, first: &NewClientGrant) -> Result<Option<ClientGrant>, sqlx::Error> {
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
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(client_grant).transpose()
    }

    async fn current_or_insert(&self, first: &NewClientGrant) -> Result<ClientGrant, sqlx::Error> {
        if let Some(grant) = self.current(first).await? {
            return Ok(grant);
        }
        if let Some(grant) = self.insert(first).await? {
            return Ok(grant);
        }
        self.current(first).await?.ok_or(sqlx::Error::RowNotFound)
    }
}

impl ClientGrantStore for PostgresClientGrantStore {
    async fn find_or_create(
        &self,
        first: NewClientGrant,
    ) -> Result<ClientGrant, ClientGrantStoreError> {
        self.current_or_insert(&first)
            .await
            .map_err(ClientGrantStoreError::new)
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
    ) -> Result<Option<ClientGrant>, ClientGrantStoreError> {
        let row = sqlx::query(concat!(
            "UPDATE client_grants SET label = $3, permissions = $4, expires_at = $5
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
        .fetch_optional(&self.pool)
        .await
        .map_err(ClientGrantStoreError::new)?;
        row.as_ref()
            .map(client_grant)
            .transpose()
            .map_err(ClientGrantStoreError::new)
    }

    async fn revoke(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        revoked_at: Timestamp,
    ) -> Result<bool, ClientGrantStoreError> {
        let revoked = sqlx::query(
            "UPDATE client_grants SET revoked_at = $3
             WHERE owner_id = $1 AND id = $2 AND replaced_at IS NULL AND revoked_at IS NULL",
        )
        .bind(owner_id)
        .bind(grant_id)
        .bind(revoked_at.to_sqlx())
        .execute(&self.pool)
        .await
        .map_err(ClientGrantStoreError::new)?
        .rows_affected();
        Ok(revoked == 1)
    }

    async fn reconnect(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        replacement: ReplacementGrant,
    ) -> Result<Option<ClientGrant>, ClientGrantStoreError> {
        let row = sqlx::query(concat!(
            "WITH replaced AS (
                 UPDATE client_grants SET replaced_at = $5
                 WHERE owner_id = $1 AND id = $2 AND replaced_at IS NULL
                   AND (revoked_at IS NOT NULL OR expires_at <= $5)
                 RETURNING owner_id, issuer, client_id, label
             )
             INSERT INTO client_grants
                 (id, owner_id, issuer, client_id, label, permissions, created_at, expires_at)
             SELECT $3, owner_id, issuer, client_id, label, $4, $5, $6 FROM replaced
             RETURNING ",
            grant_columns!()
        ))
        .bind(owner_id)
        .bind(grant_id)
        .bind(replacement.id)
        .bind(replacement.permissions.iter().collect::<Vec<_>>())
        .bind(replacement.created_at.to_sqlx())
        .bind(replacement.expires_at.to_sqlx())
        .fetch_optional(&self.pool)
        .await
        .map_err(ClientGrantStoreError::new)?;
        row.as_ref()
            .map(client_grant)
            .transpose()
            .map_err(ClientGrantStoreError::new)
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
/// two can deadlock: first the owner row with `FOR UPDATE`, then the product's own rows, then the grants
/// and tokens, and the audit entries last. A cascade from the owner row does not keep that order, so
/// delete the product's rows before the owner.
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

fn client_grant(row: &PgRow) -> Result<ClientGrant, sqlx::Error> {
    if row.try_get("narrowed")? {
        return Err(sqlx::Error::Decode(
            "the grant names chosen objects, which this release cannot apply".into(),
        ));
    }
    let permissions: Vec<String> = row.try_get("permissions")?;
    Ok(ClientGrant {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        issuer: row.try_get("issuer")?,
        client_id: row.try_get("client_id")?,
        label: row.try_get("label")?,
        permissions: permissions.into_iter().collect(),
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
