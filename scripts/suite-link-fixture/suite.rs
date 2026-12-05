//! Suite linking for the trace-e2e scenario `suite-link`. `scripts/suite_link_e2e.py overlay`
//! copies it into a generated platform product.
use std::{error::Error, sync::Arc};

use axum::{
    Router,
    extract::{Request, State},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse as _, Response},
};
use baukit_auth::Principal;
use baukit_credential_vault::CredentialCipher;
use baukit_http::ApiError;
use baukit_ratelimit::InMemoryRateLimitStore;
use baukit_suite::{
    compose::{PostgresSuite, SuiteSettings},
    config::SuiteConfig,
    domain::SuiteEvent,
    ports::{SuiteIdentity, SuiteIdentitySource, SuiteReplaySource, SuiteStoreError},
    services::{SuiteLinkTrace, SuiteUser},
};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

const PEERS: &str = include_str!("../../fixtures/suite-events/v1/peers.json");
const CATALOG: &str = include_str!("../../fixtures/suite-events/v1/catalog.json");
const SETTINGS_ENV: &str = "SUITE_LINK_SETTINGS";

#[derive(Deserialize)]
struct LinkSettings {
    app_id: String,
    cipher_keys: String,
    suite: SuiteConfig,
}

struct Identities(PgPool);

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
    async fn identity(&self, owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        let query = sqlx::query_scalar(SUBJECT_SQL).bind(owner);
        identity(
            query
                .fetch_optional(&self.0)
                .await
                .map_err(|error| storage(&error))?,
        )
    }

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

struct NoHistory;

impl SuiteReplaySource for NoHistory {
    async fn replay_since(
        &self,
        _: &mut PgConnection,
        _: Uuid,
        _: jiff::civil::Date,
    ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
        Ok(Vec::new())
    }
}

/// Turns the verified `Principal` into the `SuiteUser` the suite routes read. Peer calls carry no
/// bearer token and pass through.
async fn suite_user(State(pool): State<PgPool>, mut request: Request, next: Next) -> Response {
    if let Some(principal) = request.extensions().get::<Principal>() {
        let user = sqlx::query_scalar("SELECT user_id FROM user_identities WHERE subject = $1")
            .bind(principal.subject())
            .fetch_optional(&pool)
            .await;
        let Ok(Some(id)) = user else {
            return ApiError::unauthenticated().into_response();
        };
        request.extensions_mut().insert(SuiteUser {
            id,
            suite_subject: None,
            display_name: None,
        });
    }
    next.run(request).await
}

/// The suite routes. Merge them into the router that `protect_routes` authenticates and limits.
///
/// # Errors
///
/// Returns an error when `SUITE_LINK_SETTINGS` is missing or invalid.
pub fn router(pool: &PgPool) -> Result<Router, Box<dyn Error>> {
    let settings: LinkSettings = serde_json::from_str(&std::env::var(SETTINGS_ENV)?)?;
    let cipher = CredentialCipher::parse(&settings.cipher_keys)?;
    let config = &settings.suite;
    let settings = SuiteSettings::new(&settings.app_id, PEERS, CATALOG, config, Some(cipher))?;
    let limiter = Arc::new(InMemoryRateLimitStore::default());
    let suite = PostgresSuite::builder(pool.clone(), settings, limiter)
        .identity(Arc::new(Identities(pool.clone())))
        .replay(Arc::new(NoHistory))
        .link_trace(SuiteLinkTrace::from_env(&crate::trace_process("api"))?)
        .build()?;
    Ok(suite
        .router(suite.api())
        .layer(from_fn_with_state(pool.clone(), suite_user)))
}
