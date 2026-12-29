//! What a pod of the release before `ask_first` still does on the migrated tables.

use super::*;

const PERMISSIONS: [&str; 2] = ["notes:delete", "notes:read"];

async fn ask_first(pool: &PgPool, table: &str) -> Result<Vec<String>, TestError> {
    let statement = format!("SELECT ask_first FROM {table}");
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_older_pod_creates_credentials_that_never_ask() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let pool = &product.pool;
    let owner_id = owner(pool).await?;
    let grant: Uuid = sqlx::query_scalar(
        "INSERT INTO client_grants
             (id, owner_id, issuer, client_id, permissions, created_at, expires_at)
         VALUES ($1, $2, 'https://issuer.example', 'https://agent.example', $3,
                 now(), now() + interval '1 day')
         ON CONFLICT (owner_id, issuer, client_id) WHERE replaced_at IS NULL DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(owner_id)
    .bind(Vec::<String>::new())
    .fetch_one(pool)
    .await?;
    let changed = sqlx::query(
        "UPDATE client_grants SET label = $3, permissions = $4
         WHERE owner_id = $1 AND id = $2 AND replaced_at IS NULL
           AND revoked_at IS NULL AND expires_at > now()",
    )
    .bind(owner_id)
    .bind(grant)
    .bind("agent")
    .bind(PERMISSIONS)
    .execute(pool)
    .await?;
    assert_eq!(changed.rows_affected(), 1);
    sqlx::query(
        "INSERT INTO api_tokens
             (id, owner_id, name, token_hash, token_prefix, grants, created_at, expires_at,
              write_limit_per_day, spend_limit_per_day)
         VALUES ($1, $2, 'script', $3, 'pat_abcdefgh', $4, now(), now() + interval '1 day',
                 NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(owner_id)
    .bind(vec![7_u8; 32])
    .bind(PERMISSIONS)
    .execute(pool)
    .await?;

    for table in ["client_grants", "api_tokens"] {
        assert_eq!(
            ask_first(pool, table).await?,
            Vec::<String>::new(),
            "{table}"
        );
    }
    Ok(())
}
