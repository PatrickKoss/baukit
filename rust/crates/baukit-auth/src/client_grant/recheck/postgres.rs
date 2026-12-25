use jiff_sqlx::Timestamp as SqlTimestamp;
use sqlx::PgConnection;
use uuid::Uuid;

use super::Credential;

pub(super) async fn hold_client_grant(
    connection: &mut PgConnection,
    owner_id: Uuid,
    id: Uuid,
) -> Result<Option<Credential>, sqlx::Error> {
    let row: Option<(Vec<String>, Option<SqlTimestamp>, bool)> = sqlx::query_as(
        "SELECT permissions, expires_at,
                revoked_at IS NOT NULL OR replaced_at IS NOT NULL OR resources <> '{}'::jsonb
         FROM client_grants WHERE owner_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(owner_id)
    .bind(id)
    .fetch_optional(connection)
    .await?;
    Ok(row.map(Credential::from))
}

pub(super) async fn hold_api_token(
    connection: &mut PgConnection,
    owner_id: Uuid,
    id: Uuid,
) -> Result<Option<Credential>, sqlx::Error> {
    let row: Option<(Vec<String>, Option<SqlTimestamp>, bool)> = sqlx::query_as(
        "SELECT grants, expires_at, revoked_at IS NOT NULL
         FROM api_tokens WHERE owner_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(owner_id)
    .bind(id)
    .fetch_optional(connection)
    .await?;
    Ok(row.map(Credential::from))
}
