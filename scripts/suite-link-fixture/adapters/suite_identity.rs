//! Postgres lookups for the trace-e2e scenario `suite-link`. `scripts/suite_link_e2e.py overlay`
//! copies it next to `suite.rs` in a generated platform product.
use baukit_suite::ports::{SuiteIdentity, SuiteIdentitySource, SuiteStoreError};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

pub(crate) struct Identities(pub(crate) PgPool);

fn identity(subject: Option<String>) -> Result<SuiteIdentity, SuiteStoreError> {
    Ok(SuiteIdentity {
        subject: subject.ok_or(SuiteStoreError::NotFound)?,
        display_name: None,
    })
}

fn storage(error: &sqlx::Error) -> SuiteStoreError {
    SuiteStoreError::Storage(error.to_string())
}

const SUBJECT_SQL: &str = "SELECT subject FROM user_identities WHERE user_id = $1";

impl SuiteIdentitySource for Identities {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn identity(&self, owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        let query = sqlx::query_scalar(SUBJECT_SQL).bind(owner);
        identity(
            query
                .fetch_optional(&self.0)
                .await
                .map_err(|error| storage(&error))?,
        )
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn identity_in_transaction(
        &self,
        connection: &mut PgConnection,
        owner: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        let query = sqlx::query_scalar(SUBJECT_SQL).bind(owner);
        identity(
            query
                .fetch_optional(connection)
                .await
                .map_err(|error| storage(&error))?,
        )
    }
}

const USER_SQL: &str = "SELECT user_id FROM user_identities WHERE subject = $1";

/// The product user behind an identity provider subject.
#[tracing::instrument(skip_all, err(level = "warn"))]
pub(crate) async fn user_id_for_subject(
    pool: &PgPool,
    subject: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(USER_SQL)
        .bind(subject)
        .fetch_optional(pool)
        .await
}
