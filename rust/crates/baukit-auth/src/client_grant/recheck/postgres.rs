use sqlx::PgConnection;
use uuid::Uuid;

use super::{Credential, CredentialRow};

pub(super) async fn hold_client_grant(
    connection: &mut PgConnection,
    owner_id: Uuid,
    id: Uuid,
) -> Result<Option<Credential>, sqlx::Error> {
    let row: Option<CredentialRow> = sqlx::query_as(
        "SELECT permissions, expires_at,
                revoked_at IS NOT NULL OR replaced_at IS NOT NULL OR resources <> '{}'::jsonb,
                write_limit_per_day, spend_limit_per_day, ask_first
         FROM client_grants WHERE owner_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(owner_id)
    .bind(id)
    .fetch_optional(connection)
    .await?;
    row.map(Credential::try_from).transpose()
}

pub(super) async fn hold_api_token(
    connection: &mut PgConnection,
    owner_id: Uuid,
    id: Uuid,
) -> Result<Option<Credential>, sqlx::Error> {
    let row: Option<CredentialRow> = sqlx::query_as(
        "SELECT grants, expires_at, revoked_at IS NOT NULL, write_limit_per_day,
                spend_limit_per_day, ask_first
         FROM api_tokens WHERE owner_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(owner_id)
    .bind(id)
    .fetch_optional(connection)
    .await?;
    row.map(Credential::try_from).transpose()
}
